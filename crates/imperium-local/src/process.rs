//! Runs a runtime's server (`llama-server`, `vllm serve`, ...) as a child process and waits until
//! it is ready.

use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::process::Command;

mod output;
mod server;

use self::output::{CommandLine, last_lines};
use self::server::{ContainerGuard, ExitLog, HealthWatch, ProcessServer, WslGuard};
use crate::backend::{CURSUS, LLAMA_CPP, VLLM};
use crate::caps::{self, Process, Setup};
use crate::residency::device_lost;
use crate::supervisor::{LaunchError, LaunchFuture, LaunchSpec, Launcher, Server};

/// How long a model may take to load before the launch is abandoned.
const LOAD_TIMEOUT: Duration = Duration::from_secs(600);
const POLL: Duration = Duration::from_millis(250);

/// What the launcher asks the daemon around starting `llama-server`, so the runtime is
/// installed when a model first needs it rather than when the app starts.
pub trait RuntimeHooks: Send + Sync + fmt::Debug {
    /// A llama.cpp model is about to load with `program`; `present` says whether that file
    /// exists. Returns the `llama-server` to start instead (after installing one, when that is
    /// allowed and nothing is there), or why there is none. With `present`, a hook may start
    /// work in the background (a GPU build, a newer release) and return `program` at once.
    fn ensure(
        &self,
        program: PathBuf,
        present: bool,
    ) -> Pin<Box<dyn Future<Output = Result<PathBuf, String>> + Send>>;

    /// A model loaded with `program`.
    fn started(&self, program: &Path);
}

/// Starts each runtime's executable, found by the runtime's id: `llama-server` from a runtime
/// pack or a custom path, and `vllm`.
#[derive(Debug)]
pub struct ProcessLauncher {
    /// Runtime id and its executable.
    programs: Mutex<Vec<(String, PathBuf)>>,
    /// `docker`, the image vLLM models run in and the scope their containers are labelled with
    /// ([`crate::vllm_env::scope`]), when the managed environment is Docker's
    /// ([`crate::vllm_env`]); each model then gets a container of its own.
    docker_vllm: Mutex<Option<(PathBuf, String, String)>>,
    /// `wsl.exe`, the WSL2 distribution and `vllm`'s path inside it, when vLLM runs in WSL2 for a
    /// Windows daemon ([`crate::wsl`]); each model is then `wsl.exe -d <distro> --exec ...`.
    wsl_vllm: Mutex<Option<(PathBuf, String, String)>>,
    /// Asked before and after a llama.cpp model loads.
    hooks: Mutex<Option<Arc<dyn RuntimeHooks>>>,
    logs: PathBuf,
    /// Where llama.cpp servers save slots when their model is swapped out.
    slots: Option<PathBuf>,
    /// The data folder, whose `runtimes/cursus-server` holds the approved `cursus-server` copy
    /// ([`crate::cursus_runtime`]); `None` until set, when Cursus models cannot load.
    cursus_data: Mutex<Option<PathBuf>>,
    http: reqwest::Client,
}

impl ProcessLauncher {
    /// `server` is the `llama-server` executable and `vllm` the `vllm` one, for Hugging Face
    /// models; each model's output goes to `<logs>/llama-<model>.log`.
    pub fn new(server: PathBuf, vllm: PathBuf, logs: PathBuf) -> Self {
        ProcessLauncher {
            programs: Mutex::new(vec![(LLAMA_CPP.into(), server), (VLLM.into(), vllm)]),
            docker_vllm: Mutex::new(None),
            wsl_vllm: Mutex::new(None),
            hooks: Mutex::new(None),
            logs,
            slots: None,
            cursus_data: Mutex::new(None),
            http: reqwest::Client::new(),
        }
    }

    /// Runs Cursus models with the `cursus-server` approved under `data_dir`
    /// ([`crate::cursus_runtime::verify`]), checked again at every launch.
    pub fn with_cursus_data_dir(self, data_dir: PathBuf) -> Self {
        *self
            .cursus_data
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(data_dir);
        self
    }

    /// The approved `cursus-server` copy, verified for one launch (hashed off the async threads).
    async fn verified_cursus(&self) -> Result<crate::cursus_runtime::Verified, String> {
        let data = self
            .cursus_data
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(|| crate::cursus_runtime::HOW_TO_INSTALL.to_string())?;
        tokio::task::spawn_blocking(move || crate::cursus_runtime::verify(&data))
            .await
            .map_err(|error| format!("checking the approved cursus-server failed: {error}"))?
    }

    /// Saves the slots of models swapped out to `dir` (see [`Launcher::slot_dir`]).
    pub fn with_slot_dir(mut self, dir: PathBuf) -> Self {
        self.slots = Some(dir);
        self
    }

    /// Runs vLLM models in containers of `image`, started by `docker`, labelled with the scope of
    /// `data_dir`. Once per daemon, containers an earlier daemon of this host and data folder
    /// left behind are removed, off the start's path ([`crate::vllm_env::sweep_stale_containers`]).
    pub fn with_docker_vllm(self, docker: PathBuf, image: String, data_dir: &Path) -> Self {
        static SWEEP: std::sync::Once = std::sync::Once::new();
        let scope = crate::vllm_env::scope(data_dir);
        let sweeper = (docker.clone(), scope.clone());
        SWEEP.call_once(|| {
            std::thread::spawn(move || {
                let (docker, scope) = sweeper;
                let remote = std::env::var_os("DOCKER_HOST").is_some_and(|host| !host.is_empty());
                // Without the process list every owner would look dead: remove nothing.
                let Ok(system) = sysinfo::System::new_all() else {
                    return;
                };
                let removed = crate::vllm_env::sweep_stale_containers(
                    &docker,
                    &scope,
                    std::process::id(),
                    &|pid| system.process(sysinfo::Pid::from_u32(pid)).is_some(),
                    remote,
                    crate::vllm_env::SWEEP_TIMEOUT,
                );
                if !removed.is_empty() {
                    tracing::info!(containers = ?removed, "removed vLLM containers a previous daemon left");
                }
            });
        });
        *self
            .docker_vllm
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((docker, image, scope));
        self
    }

    /// Runs vLLM models inside the WSL2 distribution `distro`, with `program` (the path of `vllm`
    /// inside it), started by `wsl` (`wsl.exe`). The model folder is translated to its WSL path,
    /// the server listens on `127.0.0.1` inside WSL2 and is reached through WSL2's localhost
    /// forwarding, and stopping a model kills the `vllm` process inside the distribution
    /// ([`WslGuard`]), not only `wsl.exe`.
    pub fn with_wsl_vllm(self, wsl: PathBuf, distro: String, program: String) -> Self {
        *self.wsl_vllm.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((wsl, distro, program));
        self
    }

    /// Runs `program` for the runtime with id `runtime`, replacing any executable set for it.
    pub fn with_program(self, runtime: impl Into<String>, program: PathBuf) -> Self {
        self.set_program(runtime, program);
        self
    }

    /// Runs `program` for the runtime with id `runtime` from the next launch on, such as after
    /// the user picks another `llama-server` or installs a runtime pack. Servers already
    /// running are not affected.
    pub fn set_program(&self, runtime: impl Into<String>, program: PathBuf) {
        let runtime = runtime.into();
        let mut programs = self.programs.lock().unwrap_or_else(PoisonError::into_inner);
        programs.retain(|(id, _)| *id != runtime);
        programs.push((runtime, program));
    }

    /// Asks `hooks` before and after each llama.cpp model loads ([`RuntimeHooks`]).
    pub fn set_hooks(&self, hooks: Arc<dyn RuntimeHooks>) {
        *self.hooks.lock().unwrap_or_else(PoisonError::into_inner) = Some(hooks);
    }

    fn hooks(&self) -> Option<Arc<dyn RuntimeHooks>> {
        self.hooks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn program(&self, runtime: &str) -> Result<PathBuf, String> {
        self.programs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(id, _)| id == runtime)
            .map(|(_, program)| program.clone())
            .ok_or_else(|| format!("no executable is set for the {runtime} runtime"))
    }

    async fn start(&self, spec: &LaunchSpec) -> Result<Box<dyn Server>, LaunchError> {
        let RuntimeProgram {
            program,
            hooks,
            cursus,
        } = self.runtime_program(spec).await?;
        let plan = self.launch_command(spec, program)?;
        let base = format!("http://127.0.0.1:{}", plan.port);
        let program = plan.program.clone();
        let mut spawned = self.spawn_process(spec, plan, cursus.as_ref()).await?;
        let ready =
            tokio::time::timeout(LOAD_TIMEOUT, self.wait_ready(&base, &mut spawned.child)).await;
        if let (Ok(Ok(())), Some(hooks)) = (&ready, &hooks) {
            hooks.started(&program);
        }
        self.finish_start(spec, cursus, base, spawned, ready).await
    }

    async fn runtime_program(&self, spec: &LaunchSpec) -> Result<RuntimeProgram, LaunchError> {
        // A Cursus model runs the approved copy of cursus-server, hashed through a handle held for
        // the server's life, from its own folder; nothing beside the binary the user named is
        // loaded.
        let cursus = if spec.backend.id() == CURSUS {
            let verified = self.verified_cursus().await?;
            if !verified.approval.cuda
                && spec
                    .args()
                    .windows(2)
                    .any(|pair| pair[0] == "--device" && pair[1] == "cuda")
            {
                return Err(format!(
                    "the approved cursus-server ({}) was approved as a build without CUDA, so it \
                     cannot run this model on the GPU: set runtime.cursus.device to auto or cpu, or \
                     build it with `--features cuda` and approve it again with `{} \
                     use <path>`",
                    verified.approval.source.display(),
                    crate::cursus_runtime::RUNTIME_COMMAND
                )
                .into());
            }
            Some(verified)
        } else {
            None
        };
        // The approved package's folder loads only as the package: every file as
        // approved, on the `cursus-server` release it names, within its context.
        if crate::house::governed(&spec.model_path) {
            let runtime = cursus
                .as_ref()
                .and_then(|verified| verified.approval.version.clone());
            let (path, context) = (spec.model_path.clone(), spec.context);
            tokio::task::spawn_blocking(move || {
                let catalogue = crate::house::catalogue();
                crate::house::check_launch(&catalogue, &path, runtime.as_deref(), context)
            })
            .await
            .map_err(|error| format!("checking the model package failed: {error}"))??;
        }
        let mut program = match &cursus {
            Some(verified) => verified.program.clone(),
            None => self.program(spec.backend.id())?,
        };
        let hooks = (spec.backend.id() == LLAMA_CPP)
            .then(|| self.hooks())
            .flatten();
        if let Some(hooks) = &hooks {
            let present = program.is_file();
            program = hooks.ensure(program, present).await?;
        }
        Ok(RuntimeProgram {
            program,
            hooks,
            cursus,
        })
    }

    fn launch_command(
        &self,
        spec: &LaunchSpec,
        program: PathBuf,
    ) -> Result<LaunchCommand, LaunchError> {
        let docker = (spec.backend.id() == VLLM)
            .then(|| {
                self.docker_vllm
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone()
            })
            .flatten();
        let wsl = (spec.backend.id() == VLLM)
            .then(|| {
                self.wsl_vllm
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone()
            })
            .flatten();
        if docker.is_none() && wsl.is_none() {
            spec.backend.check_program(program.as_path())?;
        }
        if wsl.is_some()
            && let Some(problem) = crate::wsl::forwarding_problem_here()
        {
            return Err(problem.into());
        }
        let port = free_port()?;
        // A container is named so it can be removed; its client process is what is supervised.
        // The same goes for a `vllm` inside WSL2: `wsl.exe` is what is supervised.
        let mut in_wsl = None;
        let (program, args, container) = match (docker, wsl) {
            (Some((docker, image, scope)), _) => {
                let name = crate::vllm_env::fresh_container_name(port);
                let args =
                    crate::vllm_env::docker_run_args(&image, &name, port, &scope, &spec.args())?;
                (docker.clone(), args, Some((docker, name)))
            }
            (None, Some((wsl, distro, vllm))) => {
                let serve = spec.args();
                let args = crate::wsl::serve_args(&distro, &vllm, port, &serve)?;
                let folder = crate::wsl::model_folder(&distro, &serve)?;
                in_wsl = Some((
                    wsl.clone(),
                    distro,
                    crate::wsl::stop_pattern(&vllm, &folder, port),
                ));
                (wsl, args, None)
            }
            (None, None) => {
                let mut args = spec.args();
                args.extend(["--port".to_string(), port.to_string()]);
                (program, args, None)
            }
        };
        Ok(LaunchCommand {
            program,
            args,
            container,
            in_wsl,
            port,
        })
    }

    async fn spawn_process(
        &self,
        spec: &LaunchSpec,
        plan: LaunchCommand,
        cursus: Option<&crate::cursus_runtime::Verified>,
    ) -> Result<SpawnedProcess, LaunchError> {
        let program = plan.program.as_path();
        std::fs::create_dir_all(&self.logs).map_err(|error| error.to_string())?;
        let prefix = if cursus.is_some() { "cursus" } else { "llama" };
        let log_path = self.logs.join(format!("{prefix}-{}.log", spec.model_id));
        let log = std::fs::File::create(&log_path).map_err(|error| error.to_string())?;
        // On Linux a Cursus server runs from the descriptor it was hashed through, so the verified
        // file is the one that executes ([`crate::cursus_runtime::Verified::exec_path`]).
        let exec = cursus.map_or_else(|| program.to_path_buf(), |verified| verified.exec_path());
        let (mut setup, args) = Self::configure_caps(spec, &plan, &exec).await?;
        Self::configure_command(setup.command(), spec, &plan, &args, log, cursus)?;
        let line = CommandLine::of(program, &args);
        tracing::info!(model = %spec.model_id, argv = %line.shown, "starting the model server");
        let mut child = setup.spawn().map_err(|error| {
            tracing::error!(model = %spec.model_id, argv = %line.shown, %error, "the model server did not start");
            format!("could not start {}: {error}", program.display())
        })?;
        // In `warn` mode a container and the WSL2 VM hold their memory outside the unit: they
        // are polled instead, and a crossing is reported.
        if let Some((docker, name)) = &plan.container {
            child.poll(
                "docker stats",
                caps::container_reader(docker.clone(), name.clone()),
            );
        }
        if plan.in_wsl.is_some() {
            child.poll("the WSL2 VM's memory", caps::vm_reader());
        }
        // Written down so a daemon that dies without stopping it does not leave it running.
        if let Some(pid) = child.id() {
            crate::ledger::record(&self.logs, pid, child.started());
        }
        // From here on the container is ours to remove: by `stop`, on a failed start, or when
        // this future is dropped (a cancelled start) or the server is.
        let container = plan
            .container
            .map(|(docker, name)| ContainerGuard::new(docker, name));
        // The same for the `vllm` inside WSL2, which can outlive the `wsl.exe` that started it.
        let wsl = plan
            .in_wsl
            .map(|(wsl, distro, pattern)| WslGuard::new(wsl, distro, pattern));
        Ok(SpawnedProcess {
            child,
            log_path,
            line,
            container,
            wsl,
        })
    }

    async fn configure_caps(
        spec: &LaunchSpec,
        plan: &LaunchCommand,
        exec: &Path,
    ) -> Result<(Setup, Vec<String>), LaunchError> {
        let mut args = plan.args.clone();
        // The server starts in a cap unit of the `model` class when the daemon has caps for
        // models ([`caps`]); `enforce` mode refuses to start one it cannot cap.
        let mut setup =
            Setup::new(exec, &spec.model_id, spec.estimate_bytes).map_err(LaunchError::refused)?;
        if let Some(cap) = setup.enforced_cap() {
            if let Some((docker, _)) = &plan.container {
                if caps::runtime_enforces(docker).await {
                    args = caps::with_container_flags(args, &caps::container_flags(cap));
                } else {
                    setup.gap(format!(
                        "{}: the container runtime does not enforce memory or process limits (rootless without cgroup delegation), so the container runs without them and is polled instead",
                        spec.model_id
                    ));
                }
            }
            if let Some((wsl, distro, _)) = &plan.in_wsl {
                let systemd = caps::wsl_has_systemd(wsl, distro).await;
                let status = caps::wsl_status(systemd, caps::wsl_vm_bound_here());
                if systemd {
                    args = caps::wsl_scope_args(args, cap);
                    tracing::info!(model = %spec.model_id, "{status}");
                } else {
                    setup.gap(format!("{}: {status}", spec.model_id));
                }
            }
        }
        Ok((setup, args))
    }

    fn configure_command(
        command: &mut Command,
        spec: &LaunchSpec,
        plan: &LaunchCommand,
        args: &[String],
        log: std::fs::File,
        cursus: Option<&crate::cursus_runtime::Verified>,
    ) -> Result<(), LaunchError> {
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(|error| error.to_string())?)
            .stderr(log)
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            if plan.in_wsl.is_some() {
                // The daemon has no console: `wsl.exe` would open one.
                command.creation_flags(0x0800_0000);
            }
        }
        // The draft model is Imperium's to choose and to count in memory: llama-server must not
        // pick one up from the environment the daemon runs in.
        for variable in crate::backend::scrubbed_env(spec) {
            command.env_remove(&variable);
        }
        if let Some(allowlist) = spec.backend.env_allowlist() {
            // Only what the server needs: no secrets, no CUBECL_* switches.
            command.env_clear();
            command.envs(crate::backend::allowed_env(
                allowlist,
                std::env::vars_os()
                    .filter_map(|(name, value)| Some((name.into_string().ok()?, value))),
                cfg!(windows),
            ));
        }
        if let Some(verified) = cursus {
            command.current_dir(&verified.dir);
        } else if plan.container.is_none() && plan.in_wsl.is_none() {
            library_path(command, &plan.program);
        }
        if spec.backend.id() == VLLM {
            // vLLM reports usage to its maintainers unless told not to.
            command
                .env("VLLM_NO_USAGE_STATS", "1")
                .env("DO_NOT_TRACK", "1");
        }
        Ok(())
    }

    async fn finish_start(
        &self,
        spec: &LaunchSpec,
        cursus: Option<crate::cursus_runtime::Verified>,
        base: String,
        spawned: SpawnedProcess,
        ready: Result<Result<(), String>, tokio::time::error::Elapsed>,
    ) -> Result<Box<dyn Server>, LaunchError> {
        let SpawnedProcess {
            mut child,
            log_path,
            line,
            container,
            wsl: wsl_guard,
        } = spawned;
        match ready {
            Ok(Ok(())) => Ok(Box::new(ProcessServer {
                container,
                wsl: wsl_guard,
                watch: HealthWatch::start(&self.http, &base, cursus.is_some(), spec),
                exit_log: Some(ExitLog::new(log_path, line)),
                _held: cursus.map(|verified| (verified.held, verified.others)),
                pid: child.id(),
                child: Mutex::new(Some(child)),
                base_url: format!("{base}/v1"),
                root: base,
                http: self.http.clone(),
                restored: Mutex::default(),
            })),
            Ok(Err(status)) => {
                tracing::error!(model = %spec.model_id, argv = %line.shown, exit_code = %status, "the model server exited while loading");
                let message = if device_lost(&status) {
                    format!("the model server failed while loading ({status})")
                } else {
                    format!("the model server exited while loading ({status})")
                };
                if let Some(guard) = &wsl_guard {
                    guard.remove().await;
                }
                let hint = if let Some(guard) = &container {
                    guard.remove().await;
                    "; if the image is missing, run `imperium runtime vllm setup --docker`"
                } else if wsl_guard.is_some() {
                    "; if vLLM is not installed there, run `imperium runtime vllm setup --wsl`"
                } else {
                    ""
                };
                let log = line.log_end(&log_path);
                if device_lost(&status) || device_lost(&log) {
                    child.kill().await;
                    let cause = "the server reported graphics device loss".to_owned();
                    return Err(LaunchError::exited(message, cause));
                }
                let cause = load_failure_cause(&log);
                let shown = cause
                    .as_ref()
                    .map(|cause| format!(": {cause}"))
                    .unwrap_or_default();
                let last = match last_lines(&log) {
                    lines if lines.is_empty() => lines,
                    lines => format!("; its last output: {lines}"),
                };
                let detail = format!("{message}{shown}{hint}{last}; see {}", log_path.display());
                Err(match cause {
                    Some(cause) => LaunchError::exited(detail, cause),
                    None => LaunchError::unexplained_exit(detail, message),
                })
            }
            Err(_) => {
                tracing::error!(model = %spec.model_id, argv = %line.shown, exit_code = "none, still running", "the model server did not load the model in time");
                if let Some(guard) = &container {
                    guard.remove().await;
                }
                let forwarding = if let Some(guard) = &wsl_guard {
                    guard.remove().await;
                    "; if the log shows the server running, Windows is not reaching it: check \
                     WSL2's localhost forwarding (`localhostForwarding` and `networkingMode` in \
                     %USERPROFILE%\\.wslconfig)"
                } else {
                    ""
                };
                Err(LaunchError::timed_out(format!(
                    "the model did not load within {} s{forwarding}; see {}",
                    LOAD_TIMEOUT.as_secs(),
                    log_path.display()
                )))
            }
        }
    }

    /// Polls `/health` until the server reports ready (it answers 503 while loading); the error
    /// is a process exit or a report of graphics device loss.
    async fn wait_ready(&self, base: &str, child: &mut Process) -> Result<(), String> {
        loop {
            if let Some(status) = child.exit() {
                return Err(status);
            }
            let health = self
                .http
                .get(format!("{base}/health"))
                .timeout(server::HEALTH_TIMEOUT)
                .send()
                .await;
            if let Ok(response) = health {
                if response.status().is_success() {
                    return Ok(());
                }
                if response.status().is_server_error()
                    && device_lost(&server::health_body(response).await)
                {
                    return Err("the server reported graphics device loss".into());
                }
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

struct RuntimeProgram {
    program: PathBuf,
    hooks: Option<Arc<dyn RuntimeHooks>>,
    cursus: Option<crate::cursus_runtime::Verified>,
}

struct LaunchCommand {
    program: PathBuf,
    args: Vec<String>,
    container: Option<(PathBuf, String)>,
    in_wsl: Option<(PathBuf, String, String)>,
    port: u16,
}

struct SpawnedProcess {
    child: Process,
    log_path: PathBuf,
    line: CommandLine,
    container: Option<ContainerGuard>,
    wsl: Option<WslGuard>,
}

impl Launcher for ProcessLauncher {
    fn launch<'a>(&'a self, spec: &'a LaunchSpec) -> LaunchFuture<'a> {
        Box::pin(self.start(spec))
    }

    fn slot_dir(&self) -> Option<PathBuf> {
        self.slots.clone()
    }
}

/// The longest cause line kept, in characters.
const CAUSE_MAX_CHARS: usize = 300;

/// The line of a model server's log that says why it could not load the model, without its
/// timestamp and level. llama.cpp's own `error loading model` line wins, then the lines its
/// loader is known to fail with, then the last line that mentions an error. The generic lines
/// that only say loading failed are never the cause.
pub fn load_failure_cause(log: &str) -> Option<String> {
    const KNOWN: [&str; 6] = [
        "check_tensor_dims",
        "unknown pre-tokenizer type",
        "unknown model architecture",
        "wrong number of tensors",
        "failed to allocate",
        "out of memory",
    ];
    const GENERIC: [&str; 3] = [
        "exiting due to model loading error",
        "failed to load model",
        "failed to load the model",
    ];
    let lines: Vec<&str> = log
        .lines()
        .map(without_log_prefix)
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            !lower.is_empty() && !GENERIC.iter().any(|generic| lower.contains(generic))
        })
        .collect();
    let find = |wanted: &dyn Fn(&str) -> bool| {
        lines
            .iter()
            .rev()
            .find(|line| wanted(&line.to_ascii_lowercase()))
    };
    find(&|line| line.contains("error loading model:"))
        .or_else(|| find(&|line| KNOWN.iter().any(|known| line.contains(known))))
        .or_else(|| find(&|line| line.contains("error")))
        .map(|line| line.chars().take(CAUSE_MAX_CHARS).collect())
}

/// `line` without the `0.00.123.456 E ` llama.cpp puts before a message.
fn without_log_prefix(line: &str) -> &str {
    let line = line.trim();
    let Some((stamp, rest)) = line.split_once(' ') else {
        return line;
    };
    if !stamp.contains('.') || !stamp.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return line;
    }
    let rest = rest.trim_start();
    match rest.split_once(' ') {
        Some(("D" | "I" | "W" | "E", message)) => message.trim_start(),
        _ => rest,
    }
}

/// Asks the OS for a free port. Another process could take it before the server binds; the
/// launch then fails and is reported.
pub(crate) fn free_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|error| error.to_string())?;
    listener
        .local_addr()
        .map(|address| address.port())
        .map_err(|error| error.to_string())
}

/// Shared libraries are found beside `llama-server` (llama.cpp's own release builds) or in
/// `lib/` beside `bin/` (self-built packs); Windows finds DLLs beside the program by itself.
pub(crate) fn library_path(command: &mut Command, server: &Path) {
    if cfg!(windows) {
        return;
    }
    let Some(bin) = server.parent() else {
        return;
    };
    let mut paths: Vec<std::path::PathBuf> = [
        Some(bin.to_path_buf()),
        bin.parent().map(|pack| pack.join("lib")),
    ]
    .into_iter()
    .flatten()
    .filter(|dir| dir.is_dir())
    .collect();
    if paths.is_empty() {
        return;
    }
    let variable = if cfg!(target_os = "macos") {
        "DYLD_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    if let Some(existing) = std::env::var_os(variable) {
        paths.extend(std::env::split_paths(&existing));
    }
    if let Ok(joined) = std::env::join_paths(paths) {
        command.env(variable, joined);
    }
}

#[cfg(test)]
mod tests {
    use super::server::{
        AbortOnDrop, HealthLimits, cached_tokens_in, speculating_in, watch_health,
    };
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::Ordering;

    #[test]
    fn the_cause_line_is_read_from_a_llama_log_without_its_prefix() {
        let log = "0.00.100.000 I srv  load_model: loading model\n\
                   0.00.200.000 E llama_model_load: error loading model: check_tensor_dims: \
                   tensor 'per_layer_token_embd.weight' not found\n\
                   0.00.300.000 E srv  load_model: failed to load model, 'm.gguf'\n\
                   0.00.400.000 E srv  llama_server: exiting due to model loading error\n";
        assert_eq!(
            load_failure_cause(log).as_deref(),
            Some(
                "llama_model_load: error loading model: check_tensor_dims: tensor \
                 'per_layer_token_embd.weight' not found"
            )
        );
        assert_eq!(
            load_failure_cause("check_tensor_dims: tensor 'x' not found\n").as_deref(),
            Some("check_tensor_dims: tensor 'x' not found")
        );
        assert_eq!(
            load_failure_cause("ValueError: unsupported\n").as_deref(),
            Some("ValueError: unsupported")
        );
        assert_eq!(
            load_failure_cause("loading\nexiting due to model loading error\n"),
            None
        );
    }
    use crate::backend::LlamaCpp;
    use crate::scan::Format;
    use std::sync::Arc;

    #[test]
    fn the_slots_reply_says_whether_the_server_speculates() {
        use serde_json::json;
        assert_eq!(
            speculating_in(
                &json!([{"id": 0, "speculative": true}, {"id": 1, "speculative": true}])
            ),
            Some(true)
        );
        assert_eq!(
            speculating_in(&json!([{"id": 0, "speculative": false}])),
            Some(false)
        );
        // No field, no slots, or not a list (an error body): nothing is known.
        assert_eq!(speculating_in(&json!([{"id": 0}])), None);
        assert_eq!(speculating_in(&json!([])), None);
        assert_eq!(speculating_in(&json!({"error": {"code": 501}})), None);
    }

    #[test]
    fn the_slots_reply_gives_the_tokens_held_in_the_kv_cache() {
        use serde_json::json;
        let none = HashMap::new();
        let reply = json!([
            {"id": 0, "n_ctx": 32768, "n_prompt_tokens": 2048, "is_processing": false},
            {"id": 1, "n_ctx": 32768, "n_prompt_tokens": 1024, "is_processing": true},
            // No task yet: nothing cached.
            {"id": 2, "n_ctx": 32768, "is_processing": false}
        ]);
        assert_eq!(cached_tokens_in(&reply, &none), Some(3072));
        // Erased (or purged): the server reports the slot empty.
        let erased = json!([{"id": 0, "n_prompt_tokens": 0}]);
        assert_eq!(cached_tokens_in(&erased, &none), Some(0));
        // A slot restored on a fresh server has run no task, so the server says nothing of it:
        // what the restore read counts. Once it reports, its own count wins.
        let restored = HashMap::from([(2, 5_000), (0, 9_999)]);
        assert_eq!(cached_tokens_in(&reply, &restored), Some(3072 + 5_000));
        assert_eq!(cached_tokens_in(&json!([{"id": 0}]), &none), Some(0));
        // No slots, not slots, or an error body: nothing is known.
        assert_eq!(cached_tokens_in(&json!([]), &none), None);
        assert_eq!(
            cached_tokens_in(&json!([{"n_prompt_tokens": 5}]), &none),
            None
        );
        assert_eq!(
            cached_tokens_in(&json!({"error": {"code": 501}}), &none),
            None
        );
    }

    #[tokio::test]
    async fn a_missing_server_is_explained() {
        let launcher = ProcessLauncher::new(
            PathBuf::from("does/not/exist"),
            PathBuf::from("vllm"),
            PathBuf::from("."),
        );
        let spec = LaunchSpec {
            estimate_bytes: 0,
            cpu_moe_layers: 0,
            draft: None,
            backend: Arc::new(LlamaCpp::default()),
            format: Format::Gguf,
            gpu_memory_utilization: 0.9,
            model_id: "m".into(),
            model_path: PathBuf::from("m.gguf"),
            mmproj: None,
            context: 4096,
            pool_tokens: 4096,
            slots: 1,
            gpu_layers: 0,
            cpu_only: false,
            cache_type_k: "f16".into(),
            cache_type_v: "f16".into(),
            flash_attn: "auto".into(),
            cache_ram_mb: 0,
            slot_save_path: None,
            extra_args: Vec::new(),
        };
        let error = launcher.launch(&spec).await.err().unwrap();
        assert!(
            error.message.contains("imperium runtime install"),
            "{error}"
        );
        assert!(!error.timed_out, "a missing server fails at once");
    }

    /// A `docker` that appends its arguments to `log`.
    #[cfg(unix)]
    fn fake_docker(dir: &Path, log: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("docker");
        std::fs::write(
            &path,
            format!("#!/bin/sh\necho \"$@\" >> {}\n", log.display()),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    fn lines(log: &Path) -> Vec<String> {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Waits for the detached removal a drop starts.
    #[cfg(unix)]
    fn wait_for_lines(log: &Path, count: usize) -> Vec<String> {
        for _ in 0..200 {
            let seen = lines(log);
            if seen.len() >= count {
                return seen;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        lines(log)
    }

    #[tokio::test]
    async fn a_cursus_server_answering_503_after_it_was_ready_counts_as_crashed() {
        use std::sync::atomic::AtomicUsize;
        // cursus-server after an internal error: 200 while it serves, then 503 to everything.
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let app = axum::Router::new().route(
            "/health",
            axum::routing::get(move || {
                let counted = Arc::clone(&counted);
                async move {
                    if counted.fetch_add(1, Ordering::SeqCst) < 2 {
                        (axum::http::StatusCode::OK, r#"{"status":"ok"}"#.to_string())
                    } else {
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            r#"{"error":{"code":503,"message":"the model stopped after an internal error: boom","type":"unavailable_error"}}"#.to_string(),
                        )
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let served = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let poisoned = Arc::new(Mutex::new(None));
        let watch = HealthWatch {
            poisoned: Arc::clone(&poisoned),
            _task: AbortOnDrop(watch_health(
                reqwest::Client::new(),
                root.clone(),
                HealthLimits {
                    every: Duration::from_millis(20),
                    timeout: Duration::from_secs(5),
                    hung_after: Some(3),
                },
                Arc::clone(&poisoned),
            )),
        };
        let server = ProcessServer {
            _held: None,
            watch: Some(watch),
            exit_log: None,
            container: None,
            wsl: None,
            pid: None,
            child: Mutex::new(None),
            base_url: format!("{root}/v1"),
            root,
            http: reqwest::Client::new(),
            restored: Mutex::default(),
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while server.exited().is_none() {
            assert!(tokio::time::Instant::now() < deadline, "503 never seen");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let why = server.exited().unwrap();
        assert!(
            why.contains("internal error") && why.contains("boom"),
            "{why}"
        );
        assert!(calls.load(Ordering::SeqCst) >= 3);
        served.abort();
    }

    #[tokio::test]
    async fn a_loaded_server_whose_health_keeps_timing_out_counts_as_hung() {
        // Accepts connections and answers `/health` only after far longer than the timeout.
        let app = axum::Router::new().route(
            "/health",
            axum::routing::get(|| async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                "late"
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let served = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let poisoned = Arc::new(Mutex::new(None));
        let task = watch_health(
            reqwest::Client::new(),
            root,
            HealthLimits {
                every: Duration::from_millis(10),
                timeout: Duration::from_millis(50),
                hung_after: Some(3),
            },
            Arc::clone(&poisoned),
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while poisoned.lock().unwrap().is_none() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "never taken for hung"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let why = poisoned.lock().unwrap().clone().unwrap();
        assert!(why.contains("hung") && why.contains("3 times"), "{why}");
        task.abort();
        served.abort();
    }

    #[tokio::test]
    async fn a_server_that_does_not_answer_is_not_taken_for_a_poisoned_one() {
        let poisoned = Arc::new(Mutex::new(None));
        // Nothing listens there.
        let task = watch_health(
            reqwest::Client::new(),
            "http://127.0.0.1:9".into(),
            HealthLimits {
                every: Duration::from_millis(10),
                timeout: Duration::from_millis(100),
                hung_after: Some(1),
            },
            Arc::clone(&poisoned),
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        task.abort();
        assert!(poisoned.lock().unwrap().is_none());
    }

    #[cfg(unix)]
    fn server_with(container: Option<ContainerGuard>) -> ProcessServer {
        ProcessServer {
            _held: None,
            watch: None,
            exit_log: None,
            container,
            wsl: None,
            pid: None,
            child: Mutex::new(None),
            base_url: String::new(),
            root: String::new(),
            http: reqwest::Client::new(),
            restored: Mutex::default(),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_a_docker_server_removes_its_container_once() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let docker = fake_docker(dir.path(), &log);
        let server = server_with(Some(ContainerGuard::new(
            docker,
            "imperium-vllm-1-0-9".into(),
        )));
        server.stop().await;
        assert_eq!(lines(&log), vec!["rm -f imperium-vllm-1-0-9".to_string()]);
        // Stopping again, and dropping afterwards, remove nothing more.
        server.stop().await;
        drop(server);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(lines(&log).len(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_a_docker_server_that_was_never_stopped_removes_its_container() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let docker = fake_docker(dir.path(), &log);
        drop(server_with(Some(ContainerGuard::new(
            docker,
            "imperium-vllm-1-1-9".into(),
        ))));
        assert_eq!(
            wait_for_lines(&log, 1),
            vec!["rm -f imperium-vllm-1-1-9".to_string()]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_cancelled_start_leaves_no_container() {
        // The guard a start holds is dropped with its future when the start is cancelled.
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let docker = fake_docker(dir.path(), &log);
        let start = async {
            let _guard = ContainerGuard::new(docker, "imperium-vllm-1-2-9".into());
            std::future::pending::<()>().await;
        };
        let _ = tokio::time::timeout(Duration::from_millis(50), start).await;
        assert_eq!(
            wait_for_lines(&log, 1),
            vec!["rm -f imperium-vllm-1-2-9".to_string()]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_without_a_container_has_nothing_to_remove() {
        server_with(None).stop().await;
    }

    /// A `wsl.exe` that appends its arguments to `log` and answers `pgrep` with the exit status
    /// in `pgrep_status` (0: still running, 1: gone).
    #[cfg(unix)]
    fn fake_wsl(dir: &Path, log: &Path, pgrep_status: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let status = dir.join("pgrep_status");
        std::fs::write(&status, pgrep_status).unwrap();
        let path = dir.join("wsl.exe");
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\necho \"$@\" >> {}\ncase \"$*\" in *\" pgrep \"*) exit $(cat {});; esac\n",
                log.display(),
                status.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    const WSL_PROGRAM: &str = "/home/me/.local/share/imperium/runtimes/vllm/0.11.0/venv/bin/vllm";

    #[cfg(unix)]
    fn wsl_pattern(port: u16) -> String {
        crate::wsl::stop_pattern(WSL_PROGRAM, "/mnt/d/AI Models/Qwen", port)
    }

    #[cfg(unix)]
    fn wsl_server(guard: WslGuard) -> ProcessServer {
        ProcessServer {
            _held: None,
            wsl: Some(guard),
            ..server_with(None)
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_a_wsl_server_ends_the_process_inside_the_distro_once() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let wsl = fake_wsl(dir.path(), &log, "1");
        let pattern = wsl_pattern(41000);
        let server = wsl_server(WslGuard::new(wsl, "Ubuntu".into(), pattern.clone()));
        server.stop().await;
        // SIGTERM, then a look: nothing is left, so no SIGKILL.
        assert_eq!(
            lines(&log),
            vec![
                format!("-d Ubuntu --exec pkill -TERM -f -- {pattern}"),
                format!("-d Ubuntu --exec pgrep -f -- {pattern}"),
            ]
        );
        server.stop().await;
        drop(server);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(lines(&log).len(), 2, "stopped once");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_wsl_process_that_survives_sigterm_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let wsl = fake_wsl(dir.path(), &log, "0");
        let pattern = wsl_pattern(41001);
        let guard = WslGuard::with_grace(wsl, "Ubuntu".into(), pattern.clone(), Duration::ZERO);
        wsl_server(guard).stop().await;
        assert_eq!(
            lines(&log),
            vec![
                format!("-d Ubuntu --exec pkill -TERM -f -- {pattern}"),
                format!("-d Ubuntu --exec pgrep -f -- {pattern}"),
                format!("-d Ubuntu --exec pkill -KILL -f -- {pattern}"),
            ]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_a_wsl_server_that_was_never_stopped_ends_its_process() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let wsl = fake_wsl(dir.path(), &log, "1");
        let pattern = wsl_pattern(41002);
        drop(wsl_server(WslGuard::new(
            wsl,
            "Ubuntu".into(),
            pattern.clone(),
        )));
        assert_eq!(
            wait_for_lines(&log, 2),
            vec![
                format!("-d Ubuntu --exec pkill -TERM -f -- {pattern}"),
                format!("-d Ubuntu --exec pgrep -f -- {pattern}"),
            ]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_that_exits_on_load_reports_the_cause_line_of_its_log() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let server = dir.path().join("llama-server");
        std::fs::write(
            &server,
            "#!/bin/sh\necho \"0.00.200.000 E llama_model_load: error loading model: bad tensor\"\n\
             echo \"exiting due to model loading error\"\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755)).unwrap();
        let launcher = ProcessLauncher::new(server, PathBuf::from("vllm"), dir.path().join("logs"));
        let spec = LaunchSpec {
            estimate_bytes: 0,
            draft: None,
            backend: Arc::new(crate::backend::LlamaCpp::default()),
            format: crate::scan::Format::Gguf,
            gpu_memory_utilization: 0.5,
            model_id: "broken".into(),
            model_path: dir.path().join("broken.gguf"),
            mmproj: None,
            context: 4096,
            pool_tokens: 4096,
            slots: 1,
            gpu_layers: 0,
            cpu_moe_layers: 0,
            cpu_only: false,
            cache_type_k: "f16".into(),
            cache_type_v: "f16".into(),
            flash_attn: "auto".into(),
            cache_ram_mb: 0,
            slot_save_path: None,
            extra_args: Vec::new(),
        };
        let error = launcher.start(&spec).await.err().unwrap();
        let cause = "llama_model_load: error loading model: bad tensor";
        assert_eq!(error.exit_cause.as_deref(), Some(cause), "{error}");
        assert!(error.message.contains(cause), "{error}");
    }

    /// Everything logged through `tracing`, one line of `name=value` fields per event.
    #[cfg(unix)]
    #[derive(Clone, Default)]
    struct Logged(Arc<Mutex<Vec<String>>>);

    #[cfg(unix)]
    impl tracing::Subscriber for Logged {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            struct Line(String);
            impl tracing::field::Visit for Line {
                fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
                    self.0.push_str(&format!("{}={value:?} ", field.name()));
                }
            }
            let mut line = Line(String::new());
            event.record(&mut line);
            self.0.lock().unwrap().push(line.0);
        }

        fn enter(&self, _: &tracing::span::Id) {}

        fn exit(&self, _: &tracing::span::Id) {}
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failing_server_leaves_its_command_line_and_exit_code_in_the_log() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let server = dir.path().join("llama-server");
        // Prints its arguments, the key among them, and what llama.cpp prints for a Qwen4 file.
        std::fs::write(
            &server,
            "#!/bin/sh\necho \"started with $*\"\n\
             echo \"0.00.200.000 E llama_model_load: error loading model: error loading model \
             vocabulary: unknown pre-tokenizer type: 'qwen4'\" >&2\n\
             echo \"exiting due to model loading error\" >&2\nexit 3\n",
        )
        .unwrap();
        std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755)).unwrap();
        let launcher = ProcessLauncher::new(server, PathBuf::from("vllm"), dir.path().join("logs"));
        let spec = LaunchSpec {
            estimate_bytes: 0,
            draft: None,
            backend: Arc::new(LlamaCpp::default()),
            format: Format::Gguf,
            gpu_memory_utilization: 0.5,
            model_id: "qwen4".into(),
            model_path: dir.path().join("qwen4.gguf"),
            mmproj: None,
            context: 4096,
            pool_tokens: 4096,
            slots: 1,
            gpu_layers: 0,
            cpu_moe_layers: 0,
            cpu_only: false,
            cache_type_k: "f16".into(),
            cache_type_v: "f16".into(),
            flash_attn: "auto".into(),
            cache_ram_mb: 0,
            slot_save_path: None,
            extra_args: vec!["--api-key".into(), "sk-very-private".into()],
        };
        let logged = Logged::default();
        let guard = tracing::subscriber::set_default(logged.clone());
        let error = launcher.start(&spec).await.err().unwrap();
        drop(guard);

        let lines = logged.0.lock().unwrap().clone();
        let line = |message: &str| {
            lines
                .iter()
                .find(|line| line.contains(message))
                .unwrap_or_else(|| panic!("no {message:?} in {lines:?}"))
        };
        for line in [
            line("starting the model server"),
            line("the model server exited while loading"),
        ] {
            assert!(line.contains("argv="), "{line}");
            assert!(line.contains("qwen4.gguf"), "{line}");
            assert!(line.contains("--port"), "{line}");
        }
        let failed = line("the model server exited while loading");
        assert!(failed.contains("exit_code="), "{failed}");
        assert!(failed.contains("status: 3"), "{failed}");

        // The error carries the last lines of stderr, and nothing carries the key.
        assert!(
            error
                .message
                .contains("unknown pre-tokenizer type: 'qwen4'")
                && error.message.contains("exiting due to model loading error"),
            "{error}"
        );
        let need = crate::preflight::need_in_failure(error.exit_cause.as_deref().unwrap());
        assert_eq!(need.unwrap().name, "qwen4");
        for text in lines.iter().chain([&error.message]) {
            assert!(!text.contains("sk-very-private"), "{text}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_wsl_start_runs_wsl_with_exec_and_a_translated_folder_and_cleans_up_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let wsl = fake_wsl(dir.path(), &log, "1");
        let launcher = ProcessLauncher::new(
            PathBuf::from("llama-server"),
            PathBuf::from("vllm"),
            dir.path().join("logs"),
        )
        .with_wsl_vllm(wsl, "Ubuntu".into(), WSL_PROGRAM.into());
        let spec = LaunchSpec {
            estimate_bytes: 0,
            draft: None,
            backend: Arc::new(crate::backend::Vllm::default()),
            format: crate::scan::Format::Safetensors,
            gpu_memory_utilization: 0.5,
            model_id: "qwen".into(),
            model_path: PathBuf::from(r"D:\AI Models\Qwen"),
            mmproj: None,
            context: 4096,
            pool_tokens: 4096,
            slots: 2,
            gpu_layers: 0,
            cpu_moe_layers: 0,
            cpu_only: false,
            cache_type_k: "f16".into(),
            cache_type_v: "f16".into(),
            flash_attn: "auto".into(),
            cache_ram_mb: 0,
            slot_save_path: None,
            // An attempt to open the server to the network is rewritten.
            extra_args: vec!["--host".into(), "0.0.0.0".into()],
        };
        // The fake exits at once, which is a server that died while loading.
        let error = launcher.launch(&spec).await.err().unwrap();
        assert!(error.message.contains("exited while loading"), "{error}");
        assert!(error.message.contains("setup --wsl"), "{error}");
        let seen = lines(&log);
        let start = &seen[0];
        assert!(
            start.starts_with(&format!(
                "-d Ubuntu --exec env VLLM_NO_USAGE_STATS=1 DO_NOT_TRACK=1 VLLM_HOST_IP=127.0.0.1 {WSL_PROGRAM} serve /mnt/d/AI Models/Qwen "
            )),
            "{start}"
        );
        assert!(!start.contains("0.0.0.0"), "{start}");
        assert!(start.contains(" --host 127.0.0.1 --port "), "{start}");
        // The failed start ended whatever the relay left inside the distribution.
        assert!(
            seen.iter().any(|line| line.contains("pkill -TERM -f -- ")
                && line.contains("serve /mnt/d/AI Models/Qwen .* --port")),
            "{seen:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_wsl_start_with_a_network_folder_is_refused_before_anything_runs() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let wsl = fake_wsl(dir.path(), &log, "1");
        let launcher = ProcessLauncher::new(
            PathBuf::from("llama-server"),
            PathBuf::from("vllm"),
            dir.path().join("logs"),
        )
        .with_wsl_vllm(wsl, "Ubuntu".into(), WSL_PROGRAM.into());
        let spec = LaunchSpec {
            estimate_bytes: 0,
            draft: None,
            backend: Arc::new(crate::backend::Vllm::default()),
            format: crate::scan::Format::Safetensors,
            gpu_memory_utilization: 0.5,
            model_id: "nas".into(),
            model_path: PathBuf::from(r"\\nas\models\Qwen"),
            mmproj: None,
            context: 4096,
            pool_tokens: 4096,
            slots: 1,
            gpu_layers: 0,
            cpu_moe_layers: 0,
            cpu_only: false,
            cache_type_k: "f16".into(),
            cache_type_v: "f16".into(),
            flash_attn: "auto".into(),
            cache_ram_mb: 0,
            slot_save_path: None,
            extra_args: Vec::new(),
        };
        let error = launcher.launch(&spec).await.err().unwrap();
        assert!(error.message.contains("network path"), "{error}");
        assert!(lines(&log).is_empty());
    }
}
