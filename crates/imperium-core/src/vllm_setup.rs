//! `runtime.vllm_*`: the managed vLLM install ([`imperium_local::vllm_env`]), for the desktop
//! app. Setup and removal are the user's own calls (`rpc/access.rs`), and each runs only what the
//! user was shown: the first call returns the plan and its hash, and an approval naming another
//! hash runs nothing. Commands run without a shell on a blocking thread, their output is masked,
//! and one setup or removal runs at a time.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use imperium_local::vllm_env::{
    self, Event, Managed, Mode, Plan, Runner, SystemRunner, describe_launch, installer_variables,
    redact, removal_target,
};
use imperium_local::wsl::{self, Distro};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    RUNTIME_VLLM_PROGRESS, RuntimeVllmJob, RuntimeVllmManaged, RuntimeVllmMode, RuntimeVllmPlan,
    RuntimeVllmRemoveParams, RuntimeVllmRemoveResult, RuntimeVllmResult, RuntimeVllmSetupParams,
    RuntimeVllmSetupResult, RuntimeVllmStatusParams,
};
use sha2::{Digest, Sha256};

use crate::state::DaemonState;

/// How often an output line is announced; a new step is announced at once.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);
const NOTHING_SET_UP: &str = "No managed vLLM environment is set up.";

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

/// What this module runs on: the real system, or a test's stand-in.
#[derive(Clone)]
struct Host {
    /// Runs setup and removal.
    runner: Arc<dyn Runner + Send + Sync>,
    /// Answers status.
    quick: Arc<dyn Runner + Send + Sync>,
    windows: bool,
    linux: bool,
    distros: Arc<dyn Fn() -> Result<Vec<Distro>, String> + Send + Sync>,
}

impl Host {
    fn real() -> Self {
        Host {
            runner: Arc::new(SystemRunner::default()),
            quick: Arc::new(SystemRunner {
                timeout: Duration::from_secs(30),
            }),
            windows: cfg!(windows),
            linux: cfg!(target_os = "linux"),
            distros: Arc::new(|| wsl::list_distros(Duration::from_secs(20))),
        }
    }
}

/// What is going on in one data folder.
#[derive(Default)]
struct Slot {
    /// A setup or a removal runs.
    busy: bool,
    /// What is installed changed since the daemon read it at its start.
    changed: bool,
    job: Option<RuntimeVllmJob>,
}

static SLOTS: LazyLock<Mutex<HashMap<PathBuf, Slot>>> = LazyLock::new(Default::default);

fn with_slot<T>(data_dir: &Path, work: impl FnOnce(&mut Slot) -> T) -> T {
    let mut slots = SLOTS.lock().unwrap_or_else(PoisonError::into_inner);
    work(slots.entry(data_dir.to_path_buf()).or_default())
}

/// The one setup or removal that runs; freed when dropped, also after a panic.
struct Claim {
    state: Arc<DaemonState>,
}

impl Claim {
    fn take(state: &Arc<DaemonState>) -> Result<Self, ErrorObject> {
        let free = with_slot(state.data_dir(), |slot| {
            !std::mem::replace(&mut slot.busy, true)
        });
        if !free {
            return Err(invalid("a vLLM setup or removal is already running"));
        }
        Ok(Claim {
            state: Arc::clone(state),
        })
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let stopped = with_slot(self.state.data_dir(), |slot| {
            slot.busy = false;
            let job = slot.job.as_mut().filter(|job| job.state == "running")?;
            job.state = "failed".into();
            job.error = Some("the setup stopped unexpectedly".into());
            Some(job.clone())
        });
        if let Some(job) = stopped {
            self.state.announce(RUNTIME_VLLM_PROGRESS, job);
        }
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, ErrorObject> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?
        .map_err(invalid)
}

pub(crate) async fn status(
    state: Arc<DaemonState>,
    _params: RuntimeVllmStatusParams,
) -> Result<RuntimeVllmResult, ErrorObject> {
    status_on(state, Host::real()).await
}

pub(crate) async fn setup(
    state: Arc<DaemonState>,
    params: RuntimeVllmSetupParams,
) -> Result<RuntimeVllmSetupResult, ErrorObject> {
    setup_on(state, params, Host::real()).await
}

pub(crate) async fn remove(
    state: Arc<DaemonState>,
    params: RuntimeVllmRemoveParams,
) -> Result<RuntimeVllmRemoveResult, ErrorObject> {
    remove_on(state, params, Host::real()).await
}

async fn status_on(state: Arc<DaemonState>, host: Host) -> Result<RuntimeVllmResult, ErrorObject> {
    let settings = state.settings();
    let modes = [Mode::Venv, Mode::Docker, Mode::Wsl]
        .into_iter()
        .map(|mode| {
            let reason = if settings.models.local.enabled {
                mode.check_host(settings.daemon.server, host.windows, host.linux)
                    .err()
            } else {
                Some(crate::onboarding::local_off_message("setting up vLLM"))
            };
            RuntimeVllmMode {
                mode: mode.name().into(),
                allowed: reason.is_none(),
                reason,
            }
        })
        .collect();
    let data_dir = state.data_dir().to_path_buf();
    let windows = host.windows;
    let (managed, launch) = blocking(move || {
        let found = vllm_env::status_checked(&*host.quick, &data_dir);
        let managed = found.managed.map(|record| RuntimeVllmManaged {
            mode: record.mode.name().into(),
            version: record.version,
            distro: record.distro,
            image: record.image,
            path: found.path.map(|path| path.display().to_string()),
            size_bytes: found.size_bytes,
            present: found.present,
        });
        let launch = vllm_env::resolve_for(
            &data_dir,
            &settings.runtime.vllm,
            windows,
            &wsl::default_distro_name,
        );
        Ok((managed, describe_launch(&launch, windows)))
    })
    .await?;
    let (restart_needed, job) =
        with_slot(state.data_dir(), |slot| (slot.changed, slot.job.clone()));
    Ok(RuntimeVllmResult {
        managed,
        launch,
        modes,
        restart_needed,
        job,
    })
}

/// The hash of everything the user is shown: another version, image, mode, distribution or line
/// is another hash.
fn plan_hash(plan: &Plan, lines: &[String]) -> String {
    let shown = serde_json::json!([
        plan.mode.name(),
        plan.version,
        plan.image,
        plan.python,
        plan.distro,
        lines,
    ]);
    Sha256::digest(shown.to_string().as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

async fn setup_on(
    state: Arc<DaemonState>,
    params: RuntimeVllmSetupParams,
    host: Host,
) -> Result<RuntimeVllmSetupResult, ErrorObject> {
    crate::onboarding::require_local_on(&state, "setting up vLLM")?;
    let mode = Mode::from_name(&params.mode)
        .ok_or_else(|| invalid("mode is one of venv, docker and wsl"))?;
    let settings = state.settings();
    mode.check_host(settings.daemon.server, host.windows, host.linux)
        .map_err(invalid)?;
    let hardware = crate::onboarding::hardware(&state).await;
    let data_dir = state.data_dir().to_path_buf();
    let distros = Arc::clone(&host.distros);
    let (plan, lines) = blocking(move || {
        let mut plan = Plan::new(mode, &settings.runtime.vllm, None)?;
        let mut forwarding = None;
        if mode == Mode::Wsl {
            let found = distros()
                .map_err(|error| format!("could not list the WSL distributions: {error}"))?;
            plan.choose_distro(&found)?;
            forwarding = wsl::forwarding_problem_here();
        }
        vllm_env::check_existing(&data_dir, &plan).map_err(|error| error.to_string())?;
        let variables = installer_variables(
            std::env::vars_os()
                .filter_map(|(name, _)| name.into_string().ok())
                .map(|name| (name, String::new())),
        );
        let lines = plan.preview(&hardware, forwarding, &variables, &data_dir);
        Ok((plan, lines))
    })
    .await?;
    let shown = RuntimeVllmPlan {
        mode: mode.name().into(),
        version: plan.version.clone(),
        image: (mode == Mode::Docker).then(|| plan.image.clone()),
        distro: plan.distro.clone(),
        hash: plan_hash(&plan, &lines),
        lines,
    };
    if !params.approved {
        return Ok(RuntimeVllmSetupResult {
            plan: shown,
            started: false,
        });
    }
    if params.plan_hash.as_deref() != Some(shown.hash.as_str()) {
        return Err(invalid(
            "the plan changed since it was shown (or none was named); nothing was run: look at \
             the plan again before approving it",
        ));
    }
    let claim = Claim::take(&state)?;
    // Again, now that no removal or setup can come between this and the work.
    vllm_env::check_existing(state.data_dir(), &plan)
        .map_err(|error| invalid(error.to_string()))?;
    let job = RuntimeVllmJob {
        state: "running".into(),
        step: "starting".into(),
        line: None,
        error: None,
    };
    with_slot(state.data_dir(), |slot| slot.job = Some(job.clone()));
    state.announce(RUNTIME_VLLM_PROGRESS, job);
    tokio::task::spawn_blocking(move || run_setup(claim, &host, &plan));
    Ok(RuntimeVllmSetupResult {
        plan: shown,
        started: true,
    })
}

fn update_job(state: &DaemonState, announce: bool, change: impl FnOnce(&mut RuntimeVllmJob)) {
    let job = with_slot(state.data_dir(), |slot| {
        let job = slot.job.as_mut()?;
        change(job);
        Some(job.clone())
    });
    if let Some(job) = job.filter(|_| announce) {
        state.announce(RUNTIME_VLLM_PROGRESS, job);
    }
}

fn run_setup(claim: Claim, host: &Host, plan: &Plan) {
    let state = &claim.state;
    let data_dir = state.data_dir();
    let before = vllm_env::managed(data_dir);
    let mut last: Option<Instant> = None;
    let mut on = |event: Event| match event {
        Event::Step(text) => update_job(state, true, |job| {
            job.step = redact(&text);
            job.line = None;
        }),
        Event::Output(line) => {
            let due = last.is_none_or(|at| at.elapsed() >= PROGRESS_INTERVAL);
            if due {
                last = Some(Instant::now());
            }
            update_job(state, due, |job| job.line = Some(redact(&line)));
        }
        Event::Warning(text) => update_job(state, true, |job| {
            job.line = Some(format!("warning: {}", redact(&text)));
        }),
    };
    let result = vllm_env::setup(&*host.runner, data_dir, plan, &mut on);
    let changed = before != vllm_env::managed(data_dir);
    with_slot(data_dir, |slot| slot.changed |= changed);
    update_job(state, true, |job| match result {
        Ok(record) => {
            job.state = "done".into();
            job.step = format!("vLLM {} is set up", record.version);
            job.line = None;
        }
        Err(error) => {
            job.state = "failed".into();
            job.step = redact(&error.step);
            job.error = Some(redact(&error.message));
            let tail: Vec<String> = error.tail.iter().map(|line| redact(line)).collect();
            job.line = (!tail.is_empty()).then(|| tail.join("\n"));
        }
    });
}

fn describe_removal(record: &Managed, data_dir: &Path) -> String {
    format!(
        "the managed vLLM {} ({}) {}",
        record.version,
        record.mode.name(),
        removal_target(record, data_dir)
    )
}

async fn remove_on(
    state: Arc<DaemonState>,
    params: RuntimeVllmRemoveParams,
    host: Host,
) -> Result<RuntimeVllmRemoveResult, ErrorObject> {
    let data_dir = state.data_dir().to_path_buf();
    if !params.approved {
        let would_remove = vllm_env::managed(&data_dir).map_or_else(
            || NOTHING_SET_UP.to_string(),
            |record| {
                format!(
                    "Removes {}. Models vLLM has loaded fail once it is gone: unload them first.",
                    describe_removal(&record, &data_dir)
                )
            },
        );
        return Ok(RuntimeVllmRemoveResult {
            would_remove,
            removed: false,
        });
    }
    let claim = Claim::take(&state)?;
    blocking(move || {
        // Held until the work ends, also when the caller goes away.
        let _claim = claim;
        let mut warnings = Vec::new();
        let removed = vllm_env::remove(&*host.runner, &data_dir, &mut |event| {
            if let Event::Warning(text) = event {
                warnings.push(redact(&text));
            }
        })?;
        let Some(record) = removed else {
            return Ok(RuntimeVllmRemoveResult {
                would_remove: NOTHING_SET_UP.into(),
                removed: false,
            });
        };
        with_slot(&data_dir, |slot| {
            slot.changed = true;
            slot.job = None;
        });
        let mut would_remove = format!("Removed {}.", describe_removal(&record, &data_dir));
        for warning in warnings {
            would_remove.push_str(&format!(" Warning: {warning}"));
        }
        Ok(RuntimeVllmRemoveResult {
            would_remove,
            removed: true,
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use imperium_config::{Config, Layer, Paths, Settings};
    use imperium_local::vllm_env::{RunResult, pinned_version, venv_dir, venv_program};
    use imperium_protocol::jsonrpc::Notification;
    use tokio::sync::broadcast::Receiver;

    use super::*;

    /// Records every command; `uv venv` makes the program setup expects; a command holding
    /// `fail_on` fails after printing a line with a credential; `gate` holds the first command.
    #[derive(Default)]
    struct Fake {
        calls: Mutex<Vec<String>>,
        fail_on: Option<&'static str>,
        gate: Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl Runner for Fake {
        fn run(&self, program: &str, args: &[String], on_line: &mut dyn FnMut(&str)) -> RunResult {
            let call = format!("{program} {}", args.join(" "));
            self.calls.lock().unwrap().push(call.clone());
            if let Some(gate) = self.gate.lock().unwrap().take() {
                let _ = gate.recv();
            }
            if self.fail_on.is_some_and(|part| call.contains(part)) {
                on_line("fetching https://user:sekret@pypi.example/simple failed");
                return RunResult::Failed("exit status 1".into());
            }
            if program == "uv" && args.first().is_some_and(|arg| arg == "venv") {
                let exe = venv_program(Path::new(args.last().unwrap()), "vllm");
                std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
                std::fs::write(exe, "vllm").unwrap();
            }
            RunResult::Ok
        }
    }

    fn distro(name: &str) -> Distro {
        Distro {
            name: name.into(),
            default: true,
            state: "Running".into(),
            version: 2,
        }
    }

    fn host(fake: &Arc<Fake>) -> Host {
        Host {
            runner: fake.clone(),
            quick: fake.clone(),
            windows: false,
            linux: true,
            distros: Arc::new(|| Ok(vec![distro("Ubuntu")])),
        }
    }

    fn settings(change: impl FnOnce(&mut Settings)) -> Settings {
        let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        settings.models.local.enabled = true;
        change(&mut settings);
        settings
    }

    fn daemon(home: &Path, change: impl FnOnce(&mut Settings)) -> Arc<DaemonState> {
        DaemonState::new(Paths::under(home), settings(change), None)
    }

    async fn ask(
        state: &Arc<DaemonState>,
        host: Host,
        mode: &str,
        hash: Option<&str>,
    ) -> Result<RuntimeVllmSetupResult, ErrorObject> {
        let params = RuntimeVllmSetupParams {
            mode: mode.into(),
            approved: hash.is_some(),
            plan_hash: hash.map(str::to_string),
        };
        setup_on(Arc::clone(state), params, host).await
    }

    async fn removal(
        state: &Arc<DaemonState>,
        host: Host,
        approved: bool,
    ) -> Result<RuntimeVllmRemoveResult, ErrorObject> {
        remove_on(
            Arc::clone(state),
            RuntimeVllmRemoveParams { approved },
            host,
        )
        .await
    }

    /// The job of the progress notification that ends the setup.
    async fn finished(progress: &mut Receiver<Notification>) -> RuntimeVllmJob {
        loop {
            let sent = progress.recv().await.unwrap();
            if sent.method != RUNTIME_VLLM_PROGRESS {
                continue;
            }
            let job: RuntimeVllmJob = serde_json::from_value(sent.params).unwrap();
            if job.state != "running" {
                return job;
            }
        }
    }

    fn write_record(state: &DaemonState, record: serde_json::Value) -> PathBuf {
        let root = vllm_env::root(state.data_dir());
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("managed.json"), record.to_string()).unwrap();
        root
    }

    #[tokio::test]
    async fn setup_without_approval_returns_the_plan_and_hash_and_runs_nothing() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), |_| {});
        let fake = Arc::new(Fake::default());
        let answer = ask(&state, host(&fake), "venv", None).await.unwrap();
        assert!(!answer.started);
        assert_eq!(answer.plan.version, pinned_version());
        assert_eq!(answer.plan.hash.len(), 64);
        assert!(
            answer.plan.lines.iter().any(|line| line.contains("GiB")),
            "{:?}",
            answer.plan.lines
        );
        assert!(fake.calls.lock().unwrap().is_empty());
        assert!(!vllm_env::root(state.data_dir()).exists());
    }

    #[tokio::test]
    async fn an_approval_of_another_plan_runs_nothing_and_says_the_plan_changed() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), |_| {});
        let fake = Arc::new(Fake::default());
        let windows = |name: &'static str| Host {
            windows: true,
            linux: true,
            distros: Arc::new(move || Ok(vec![distro(name)])),
            ..host(&fake)
        };
        let venv = ask(&state, windows("Ubuntu"), "venv", None).await.unwrap();
        let docker = ask(&state, windows("Ubuntu"), "docker", None)
            .await
            .unwrap();
        let wsl = ask(&state, windows("Ubuntu"), "wsl", None).await.unwrap();
        let other_version = daemon(home.path(), |settings| {
            settings.runtime.vllm.version = "0.0.1".into();
        });
        let other_image = daemon(home.path(), |settings| {
            settings.runtime.vllm.docker_image = "vllm/vllm-openai:other".into();
        });
        for (state, name, mode, hash) in [
            (&other_version, "Ubuntu", "venv", &venv.plan.hash),
            (&other_image, "Ubuntu", "docker", &docker.plan.hash),
            (&state, "Ubuntu", "docker", &venv.plan.hash),
            (&state, "Debian", "wsl", &wsl.plan.hash),
        ] {
            let error = ask(state, windows(name), mode, Some(hash))
                .await
                .unwrap_err();
            assert!(error.message.contains("plan changed"), "{}", error.message);
        }
        assert!(fake.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn setup_is_refused_with_the_clis_reason_and_status_says_why() {
        let home = tempfile::tempdir().unwrap();
        let fake = Arc::new(Fake::default());
        let off = daemon(home.path(), |settings| {
            settings.models.local.enabled = false;
        });
        let server = daemon(home.path(), |settings| settings.daemon.server = true);
        let plain = daemon(home.path(), |_| {});
        let not_linux = Host {
            windows: true,
            linux: false,
            ..host(&fake)
        };
        for (state, host, mode, reason) in [
            (
                &off,
                host(&fake),
                "venv",
                "refused while local models are off",
            ),
            (&server, host(&fake), "docker", "unavailable on a server"),
            (&plain, not_linux, "venv", "vLLM runs on Linux"),
            (
                &plain,
                host(&fake),
                "wsl",
                "--wsl is for Imperium running on Windows",
            ),
        ] {
            let error = ask(state, host.clone(), mode, None).await.unwrap_err();
            assert!(error.message.contains(reason), "{}", error.message);
            let modes = status_on(Arc::clone(state), host).await.unwrap().modes;
            let row = modes.iter().find(|row| row.mode == mode).unwrap();
            assert!(!row.allowed, "{mode}");
            let said = row.reason.as_deref().unwrap();
            assert!(said.contains(reason), "{said}");
        }
        let modes = status_on(plain, host(&fake)).await.unwrap().modes;
        let allowed: Vec<&str> = modes
            .iter()
            .filter(|row| row.allowed)
            .map(|row| row.mode.as_str())
            .collect();
        assert_eq!(allowed, ["venv", "docker"]);
        assert!(fake.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_second_setup_or_removal_is_refused_and_the_first_ends_done() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), |_| {});
        let (open, gate) = mpsc::channel();
        let fake = Arc::new(Fake {
            gate: Mutex::new(Some(gate)),
            ..Fake::default()
        });
        let shown = ask(&state, host(&fake), "venv", None).await.unwrap();
        let mut progress = state.announcements();
        let started = ask(&state, host(&fake), "venv", Some(&shown.plan.hash))
            .await
            .unwrap();
        assert!(started.started);
        let again = ask(&state, host(&fake), "venv", Some(&shown.plan.hash))
            .await
            .unwrap_err();
        assert!(
            again.message.contains("already running"),
            "{}",
            again.message
        );
        let removing = removal(&state, host(&fake), true).await.unwrap_err();
        assert!(
            removing.message.contains("already running"),
            "{}",
            removing.message
        );
        open.send(()).unwrap();
        assert_eq!(finished(&mut progress).await.state, "done");
    }

    #[tokio::test]
    async fn a_failed_setup_names_the_step_masks_its_lines_and_records_nothing() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), |_| {});
        let fake = Arc::new(Fake {
            fail_on: Some("pip install"),
            ..Fake::default()
        });
        let shown = ask(&state, host(&fake), "venv", None).await.unwrap();
        let mut progress = state.announcements();
        ask(&state, host(&fake), "venv", Some(&shown.plan.hash))
            .await
            .unwrap();
        let job = finished(&mut progress).await;
        assert_eq!(job.state, "failed");
        assert!(job.step.starts_with("installing vLLM"), "{}", job.step);
        let lines = job.line.unwrap();
        assert!(lines.contains("pypi.example"), "{lines}");
        assert!(!lines.contains("sekret"), "{lines}");
        assert!(
            !vllm_env::root(state.data_dir())
                .join("managed.json")
                .exists()
        );
        let after = status_on(Arc::clone(&state), host(&fake)).await.unwrap();
        assert!(after.managed.is_none());
        assert!(!after.restart_needed);
        assert_eq!(after.job.unwrap().state, "failed");
    }

    #[tokio::test]
    async fn after_a_setup_status_names_mode_version_and_size_and_asks_for_a_restart() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), |_| {});
        let fake = Arc::new(Fake::default());
        let shown = ask(&state, host(&fake), "venv", None).await.unwrap();
        let mut progress = state.announcements();
        ask(&state, host(&fake), "venv", Some(&shown.plan.hash))
            .await
            .unwrap();
        assert_eq!(finished(&mut progress).await.state, "done");
        let after = status_on(Arc::clone(&state), host(&fake)).await.unwrap();
        let managed = after.managed.unwrap();
        assert_eq!(managed.mode, "venv");
        assert_eq!(managed.version, pinned_version());
        assert!(managed.size_bytes.unwrap() > 0);
        assert!(managed.present);
        assert!(after.restart_needed);
    }

    /// The preview removes nothing; the approval removes what `record` names and nothing beside
    /// it. Returns the commands the removal ran.
    async fn removed(state: &Arc<DaemonState>, root: &Path) -> Vec<String> {
        let fake = Arc::new(Fake::default());
        let beside = root.join("notes.txt");
        std::fs::write(&beside, "keep").unwrap();
        let preview = removal(state, host(&fake), false).await.unwrap();
        assert!(!preview.removed);
        assert!(preview.would_remove.starts_with("Removes the managed vLLM"));
        assert!(root.join("managed.json").is_file());
        assert!(fake.calls.lock().unwrap().is_empty());
        let done = removal(state, host(&fake), true).await.unwrap();
        assert!(done.removed, "{}", done.would_remove);
        assert!(!root.join("managed.json").exists());
        assert!(beside.is_file());
        let calls = fake.calls.lock().unwrap().clone();
        let after = status_on(Arc::clone(state), host(&fake)).await.unwrap();
        assert!(after.managed.is_none());
        assert!(after.restart_needed);
        calls
    }

    #[tokio::test]
    async fn removing_a_venv_deletes_its_folder_and_record_only() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), |_| {});
        let root = write_record(
            &state,
            serde_json::json!({"mode": "venv", "version": "1.2.3"}),
        );
        let venv = venv_dir(state.data_dir(), "1.2.3");
        std::fs::create_dir_all(&venv).unwrap();
        assert!(removed(&state, &root).await.is_empty());
        assert!(!root.join("1.2.3").exists());
    }

    #[tokio::test]
    async fn removing_a_docker_setup_removes_its_image_and_record_only() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), |_| {});
        let root = write_record(
            &state,
            serde_json::json!({"mode": "docker", "version": "1.2.3", "image": "vllm/x:1"}),
        );
        assert_eq!(removed(&state, &root).await, ["docker rmi vllm/x:1"]);
    }

    #[tokio::test]
    async fn removing_a_wsl_setup_removes_its_folder_in_the_distribution_only() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), |_| {});
        let dir = format!("/home/me/{}/1.2.3", wsl::HOME_SUBDIR);
        let root = write_record(
            &state,
            serde_json::json!({
                "mode": "wsl", "version": "1.2.3", "distro": "Ubuntu",
                "venv": format!("{dir}/venv"),
            }),
        );
        let calls = removed(&state, &root).await;
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(calls[0].ends_with(&format!("rm -rf -- {dir}")), "{calls:?}");
    }

    #[tokio::test]
    async fn removing_with_nothing_set_up_says_so() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), |_| {});
        let fake = Arc::new(Fake::default());
        for approved in [false, true] {
            let answer = removal(&state, host(&fake), approved).await.unwrap();
            assert!(!answer.removed);
            assert_eq!(answer.would_remove, NOTHING_SET_UP);
        }
        assert!(fake.calls.lock().unwrap().is_empty());
    }
}
