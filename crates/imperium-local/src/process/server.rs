//! A running model server, its health and the resources it owns.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use tokio::process::Command;

use super::{CommandLine, POLL};
use crate::caps::Process;
use crate::residency::device_lost;
use crate::supervisor::{
    KvTokensFuture, LaunchSpec, Server, SlotFuture, SlotTransfer, SpeculatingFuture, StopFuture,
};

/// Saving or restoring a slot can take time when a long context holds gigabytes of KV cache.
const SLOT_TIMEOUT: Duration = Duration::from_secs(300);
/// How often a loaded server is asked whether it still serves ([`watch_health`]), and how
/// long one answer may take.
const HEALTH_EVERY: Duration = Duration::from_secs(2);
pub(super) const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a `GET /slots` KV read may take before the residency controller gives up on it.
const KV_READ_TIMEOUT: Duration = Duration::from_secs(5);
/// `/health` timeouts in a row after which a loaded `cursus-server` is taken for hung.
const CURSUS_HUNG_AFTER: u32 = 3;

/// A running server process; dropping it kills the process.
pub(super) struct ProcessServer {
    /// The container of a vLLM model run in Docker; removed by [`Server::stop`] or on drop.
    pub(super) container: Option<ContainerGuard>,
    /// The `vllm` process inside WSL2 of a model run there; killed by [`Server::stop`] or on drop.
    pub(super) wsl: Option<WslGuard>,
    /// The handle the approved `cursus-server` copy was hashed through, held while the server
    /// runs so the file cannot be replaced under it (Windows).
    pub(super) _held: Option<(std::fs::File, Vec<std::fs::File>)>,
    /// The server's background health check.
    pub(super) watch: Option<HealthWatch>,
    pub(super) exit_log: Option<ExitLog>,
    /// Killed on drop if [`Server::stop`] has not taken it.
    pub(super) child: Mutex<Option<Process>>,
    /// The process id, for resource readings; kept after [`Server::stop`] takes the child.
    pub(super) pid: Option<u32>,
    pub(super) base_url: String,
    /// The server's address without `/v1`, where llama.cpp's `/slots` endpoints are.
    pub(super) root: String,
    pub(super) http: reqwest::Client,
    /// Tokens restored into each slot by [`Server::restore_slot`], until the slot is erased:
    /// `/slots` says nothing of a slot that has run no task since the server started, though a
    /// restore filled its cells ([`cached_tokens_in`]).
    pub(super) restored: Mutex<HashMap<u32, u64>>,
}

impl ProcessServer {
    /// `GET /slots` (llama.cpp b12180): each slot's `speculative` flag is true when the server
    /// has a speculative decoding context. `None` when the reply cannot be read (`--no-slots`,
    /// an older server).
    async fn slots_speculating(&self) -> Option<bool> {
        let response = self
            .http
            .get(format!("{}/slots", self.root))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let slots: serde_json::Value = response.json().await.ok()?;
        speculating_in(&slots)
    }

    /// `GET /slots` on the server's own loopback port (llama.cpp b12180): the tokens its slots
    /// hold in the KV cache. A short timeout, so one slow server does not hold the residency
    /// controller's look back. `None` when the reply cannot be read.
    async fn slots_tokens(&self) -> Option<u64> {
        let response = self
            .http
            .get(format!("{}/slots", self.root))
            .timeout(KV_READ_TIMEOUT)
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let slots: serde_json::Value = response.json().await.ok()?;
        let restored = self
            .restored
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        cached_tokens_in(&slots, &restored)
    }

    /// `POST /slots/{slot}?action=save|restore` with the file name (llama.cpp b12180); the
    /// reply counts tokens in `n_saved`/`n_restored` and bytes in `n_written`/`n_read`.
    async fn slot_action(
        &self,
        slot: u32,
        action: &str,
        file: &str,
    ) -> Result<SlotTransfer, String> {
        let url = format!("{}/slots/{slot}?action={action}", self.root);
        let response = self
            .http
            .post(&url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(serde_json::json!({ "filename": file }).to_string())
            .timeout(SLOT_TIMEOUT)
            .send()
            .await
            .map_err(|error| format!("{action} slot {slot}: {error}"))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| format!("{action} slot {slot}: {error}"))?;
        let body: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        if !status.is_success() {
            let message = body["error"]["message"].as_str().unwrap_or(&text);
            return Err(format!("{action} slot {slot}: {status}: {message}"));
        }
        let (tokens, bytes) = match action {
            "save" => ("n_saved", "n_written"),
            // Erasing frees cells; it moves no bytes.
            "erase" => ("n_erased", "n_bytes_none"),
            _ => ("n_restored", "n_read"),
        };
        let transfer = SlotTransfer {
            tokens: body[tokens].as_u64().unwrap_or(0),
            bytes: body[bytes].as_u64().unwrap_or(0),
        };
        {
            let mut restored = self.restored.lock().unwrap_or_else(PoisonError::into_inner);
            match action {
                "restore" => {
                    restored.insert(slot, transfer.tokens);
                }
                "erase" => {
                    restored.remove(&slot);
                }
                _ => {}
            }
        }
        Ok(transfer)
    }
}

impl Server for ProcessServer {
    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn save_slot<'a>(&'a self, slot: u32, file: &'a str) -> SlotFuture<'a> {
        Box::pin(self.slot_action(slot, "save", file))
    }

    fn restore_slot<'a>(&'a self, slot: u32, file: &'a str) -> SlotFuture<'a> {
        Box::pin(self.slot_action(slot, "restore", file))
    }

    /// `POST /slots/{slot}?action=erase` (llama.cpp b12180): frees the slot's KV cells.
    fn erase_slot(&self, slot: u32) -> SlotFuture<'_> {
        Box::pin(self.slot_action(slot, "erase", ""))
    }

    fn speculating(&self) -> SpeculatingFuture<'_> {
        Box::pin(self.slots_speculating())
    }

    fn kv_tokens(&self) -> KvTokensFuture<'_> {
        Box::pin(self.slots_tokens())
    }

    fn stop(&self) -> StopFuture<'_> {
        let child = self
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        Box::pin(async move {
            // One that has exited on its own (see `exited`) is already gone.
            if let Some(mut child) = child {
                child.kill().await;
            }
            // Killing `docker run` leaves its container running.
            if let Some(guard) = &self.container {
                guard.remove().await;
            }
            // Killing `wsl.exe` need not end the `vllm` it started inside the distribution.
            if let Some(guard) = &self.wsl {
                guard.remove().await;
            }
        })
    }

    fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Reports a failed health check or asks the OS whether the process has exited.
    /// A child [`Server::stop`] took will not be reported as a process exit.
    fn exited(&self) -> Option<String> {
        if let Some(watch) = &self.watch
            && let Some(why) = watch
                .poisoned
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        {
            return Some(why);
        }
        let mut child = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        // Not knowing is not a crash: calls to it still say whether it serves.
        let status = child.as_mut()?.exit()?;
        let lost = self.exit_log.as_ref().is_some_and(ExitLog::device_lost);
        let detail = if lost { ": graphics device loss" } else { "" };
        Some(format!("the server exited ({status}){detail}"))
    }
}

/// The `/health` watch and why the server stopped serving, if it did.
pub(super) struct HealthWatch {
    pub(super) poisoned: Arc<Mutex<Option<String>>>,
    pub(super) _task: AbortOnDrop,
}

impl HealthWatch {
    pub(super) fn start(
        http: &reqwest::Client,
        root: &str,
        cursus: bool,
        spec: &LaunchSpec,
    ) -> Option<Self> {
        let gpu = !spec.cpu_only
            && (spec.gpu_layers > 0
                || spec
                    .draft
                    .as_ref()
                    .is_some_and(|draft| draft.gpu_layers != Some(0)));
        if !cursus && !gpu {
            return None;
        }
        let poisoned = Arc::new(Mutex::new(None));
        let task = watch_health(
            http.clone(),
            root.to_owned(),
            HealthLimits {
                every: HEALTH_EVERY,
                timeout: HEALTH_TIMEOUT,
                hung_after: cursus.then_some(CURSUS_HUNG_AFTER),
            },
            Arc::clone(&poisoned),
        );
        Some(Self {
            poisoned,
            _task: AbortOnDrop(task),
        })
    }
}

/// The bounded log tail is read and classified once, only after the process exits.
pub(super) struct ExitLog {
    path: PathBuf,
    line: CommandLine,
    device_lost: OnceLock<bool>,
}

impl ExitLog {
    pub(super) fn new(path: PathBuf, line: CommandLine) -> Self {
        Self {
            path,
            line,
            device_lost: OnceLock::new(),
        }
    }

    fn device_lost(&self) -> bool {
        *self
            .device_lost
            .get_or_init(|| device_lost(&self.line.log_end(&self.path)))
    }
}

/// Aborts a task when dropped.
pub(super) struct AbortOnDrop(pub(super) tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Probe cadence and timeout. Only Cursus treats repeated timeouts or a generic 503 as a crash.
#[derive(Debug, Clone, Copy)]
pub(super) struct HealthLimits {
    pub(super) every: Duration,
    pub(super) timeout: Duration,
    pub(super) hung_after: Option<u32>,
}

/// Whether something accepts a TCP connection at `root` (`http://host:port`) within `limit`.
async fn accepts(root: &str, limit: Duration) -> bool {
    let address = root.trim_start_matches("http://").trim_end_matches('/');
    matches!(
        tokio::time::timeout(limit, tokio::net::TcpStream::connect(address)).await,
        Ok(Ok(_))
    )
}

/// Watches health replies for explicit device loss across runtimes. Cursus also reports an
/// internal error as 503 or hangs after the engine stops, even while the process is still up.
pub(super) fn watch_health(
    http: reqwest::Client,
    root: String,
    limits: HealthLimits,
    poisoned: Arc<Mutex<Option<String>>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut timeouts = 0_u32;
        loop {
            tokio::time::sleep(limits.every).await;
            let response = match http
                .get(format!("{root}/health"))
                .timeout(limits.timeout)
                .send()
                .await
            {
                Ok(response) => {
                    timeouts = 0;
                    response
                }
                Err(error) if error.is_timeout() && limits.hung_after.is_some() => {
                    // A refused or unreachable port can also time out (Windows retries a
                    // refused connect), and is left to the process check: count only a server
                    // that accepts the connection and then does not answer.
                    if !accepts(&root, limits.timeout).await {
                        continue;
                    }
                    timeouts += 1;
                    if limits.hung_after.is_some_and(|limit| timeouts >= limit) {
                        *poisoned.lock().unwrap_or_else(PoisonError::into_inner) = Some(format!(
                            "the server is hung: /health did not answer within {} ms {timeouts} \
                             times in a row",
                            limits.timeout.as_millis()
                        ));
                        return;
                    }
                    continue;
                }
                Err(_) => continue,
            };
            let status = response.status();
            if !status.is_server_error() {
                continue;
            }
            let body = health_body(response).await;
            if device_lost(&body) {
                *poisoned.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some("the server reported graphics device loss".into());
                return;
            }
            if limits.hung_after.is_none() || status != reqwest::StatusCode::SERVICE_UNAVAILABLE {
                continue;
            }
            let message = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|value| value["error"]["message"].as_str().map(str::to_string))
                .unwrap_or(body);
            let message: String = message.chars().take(300).collect();
            *poisoned.lock().unwrap_or_else(PoisonError::into_inner) = Some(format!(
                "the server stopped serving after an internal error (503: {message})"
            ));
            return;
        }
    })
}

/// The bounded beginning of a local health error response.
pub(super) async fn health_body(mut response: reqwest::Response) -> String {
    const LIMIT: usize = 16 * 1024;
    let mut body = Vec::new();
    while body.len() < LIMIT {
        let Ok(Some(chunk)) = response.chunk().await else {
            break;
        };
        body.extend_from_slice(&chunk[..chunk.len().min(LIMIT - body.len())]);
    }
    String::from_utf8_lossy(&body).into_owned()
}

/// A model's Docker container, removed when this is dropped unless [`ContainerGuard::remove`]
/// already did it, so a cancelled start, a stopped or dropped server and a daemon shutting down
/// leave nothing running (a killed daemon is covered by the sweep at the next start,
/// [`crate::vllm_env::sweep_stale_containers`]).
#[derive(Debug)]
pub(crate) struct ContainerGuard {
    docker: PathBuf,
    name: String,
    /// Cleared by whoever removes the container, so it is removed once.
    armed: AtomicBool,
}

impl ContainerGuard {
    pub(crate) fn new(docker: PathBuf, name: String) -> Self {
        ContainerGuard {
            docker,
            name,
            armed: AtomicBool::new(true),
        }
    }

    /// `docker rm -f <name>`, awaited. Failures are not errors (it may be gone already).
    pub(crate) async fn remove(&self) {
        if !self.armed.swap(false, Ordering::SeqCst) {
            return;
        }
        let _ = Command::new(&self.docker)
            .args(["rm", "-f", &self.name])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
}

impl Drop for ContainerGuard {
    /// Starts the removal and does not wait for it (a reaper thread collects the process), so
    /// dropping never blocks the runtime.
    fn drop(&mut self) {
        if !self.armed.swap(false, Ordering::SeqCst) {
            return;
        }
        let spawned = std::process::Command::new(&self.docker)
            .args(["rm", "-f", &self.name])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(mut child) = spawned {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

/// How long a `vllm` inside WSL2 is given to end after SIGTERM before it is sent SIGKILL.
const WSL_STOP_GRACE: Duration = Duration::from_secs(10);

/// A model's `vllm` process inside a WSL2 distribution: ended when this is stopped or dropped
/// unless [`WslGuard::remove`] already did it. `wsl.exe` is only the relay to it, and killing
/// the relay does not reliably end what it started, so the process is found by its command line
/// (the `vllm` path, `serve`, the model folder and the port, so another model is never
/// matched) and signalled inside the distribution: SIGTERM first (vLLM shuts its engine and
/// workers down), SIGKILL if it is still there after the grace period. A daemon that is killed
/// leaves it running; nothing sweeps those yet.
#[derive(Debug)]
pub(crate) struct WslGuard {
    wsl: PathBuf,
    distro: String,
    /// The `pkill -f` pattern ([`crate::wsl::stop_pattern`]).
    pattern: String,
    grace: Duration,
    /// Cleared by whoever stops it, so it is stopped once.
    armed: AtomicBool,
}

impl WslGuard {
    pub(crate) fn new(wsl: PathBuf, distro: String, pattern: String) -> Self {
        Self::with_grace(wsl, distro, pattern, WSL_STOP_GRACE)
    }

    pub(super) fn with_grace(
        wsl: PathBuf,
        distro: String,
        pattern: String,
        grace: Duration,
    ) -> Self {
        WslGuard {
            wsl,
            distro,
            pattern,
            grace,
            armed: AtomicBool::new(true),
        }
    }

    /// `wsl.exe -d <distro> --exec <tool> -f -- <pattern>` for `pkill -TERM`, `pkill -KILL` or
    /// `pgrep` (success means a match is still running).
    fn args(&self, tool: &[&str]) -> Vec<String> {
        let mut command: Vec<&str> = tool.to_vec();
        command.extend(["-f", "--", self.pattern.as_str()]);
        crate::wsl::exec_args(&self.distro, &command)
    }

    async fn run(&self, args: &[String]) -> bool {
        let mut command = Command::new(&self.wsl);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            command.creation_flags(0x0800_0000);
        }
        command.status().await.is_ok_and(|status| status.success())
    }

    /// Sends SIGTERM, waits up to the grace period for the process to go, then SIGKILL if it did
    /// not. Failures are not errors (the distribution may be shut down, so nothing runs).
    pub(crate) async fn remove(&self) {
        if !self.armed.swap(false, Ordering::SeqCst) {
            return;
        }
        let _ = self.run(&self.args(&["pkill", "-TERM"])).await;
        let deadline = tokio::time::Instant::now() + self.grace;
        let pgrep = self.args(&["pgrep"]);
        loop {
            if !self.run(&pgrep).await {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(POLL).await;
        }
        let _ = self.run(&self.args(&["pkill", "-KILL"])).await;
    }
}

impl Drop for WslGuard {
    /// Does the same on a thread of its own and does not wait for it, so dropping never blocks
    /// the runtime.
    fn drop(&mut self) {
        if !self.armed.swap(false, Ordering::SeqCst) {
            return;
        }
        let (wsl, term, pgrep, kill, grace) = (
            self.wsl.clone(),
            self.args(&["pkill", "-TERM"]),
            self.args(&["pgrep"]),
            self.args(&["pkill", "-KILL"]),
            self.grace,
        );
        std::thread::spawn(move || {
            let run = |args: &[String]| {
                let mut command = std::process::Command::new(&wsl);
                command
                    .args(args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    command.creation_flags(0x0800_0000);
                }
                command.status().is_ok_and(|status| status.success())
            };
            run(&term);
            let deadline = std::time::Instant::now() + grace;
            loop {
                if !run(&pgrep) {
                    return;
                }
                if std::time::Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(POLL);
            }
            run(&kill);
        });
    }
}

/// Whether any slot in a `/slots` reply has a speculative decoding context; `None` when the
/// reply has no slot with the field.
pub(super) fn speculating_in(slots: &serde_json::Value) -> Option<bool> {
    let flags: Vec<bool> = slots
        .as_array()?
        .iter()
        .filter_map(|slot| slot["speculative"].as_bool())
        .collect();
    (!flags.is_empty()).then(|| flags.contains(&true))
}

/// The tokens the slots of a `/slots` reply hold in the KV cache. llama.cpp b12180 has no KV
/// usage metric; each slot reports `n_prompt_tokens`, the length of its cached sequence
/// (`prompt.tokens`), which the server clears together with the cells (erase, purge, a failed
/// decode) and keeps while the cells stay (an idle slot keeps its cache). A slot reports it only
/// once it has run a task since the server started: one that has not holds nothing, unless a
/// restore filled it, which `restored` (tokens restored into each slot, by slot id) counts.
/// Cells shared between slots are counted once per slot, so the sum can only overstate the
/// fill. `None` when the reply is not a list of slots.
pub(super) fn cached_tokens_in(
    slots: &serde_json::Value,
    restored: &HashMap<u32, u64>,
) -> Option<u64> {
    let slots = slots.as_array()?;
    let ids: Vec<u64> = slots
        .iter()
        .map(|slot| slot["id"].as_u64())
        .collect::<Option<_>>()?;
    if ids.is_empty() {
        return None;
    }
    Some(
        slots
            .iter()
            .zip(ids)
            .map(|(slot, id)| {
                slot["n_prompt_tokens"].as_u64().unwrap_or_else(|| {
                    u32::try_from(id)
                        .ok()
                        .and_then(|id| restored.get(&id).copied())
                        .unwrap_or(0)
                })
            })
            .fold(0u64, u64::saturating_add),
    )
}
