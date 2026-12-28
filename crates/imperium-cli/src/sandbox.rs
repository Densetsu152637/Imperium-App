//! `imperium sandbox`: runs one command in a throwaway sandbox, and says what sandbox this
//! machine has.
//!
//! `exec` runs in this process, not through the daemon: it copies the workspace into a private
//! run folder, runs the program there with the network off and a clean environment, inside a cap
//! unit, and deletes the folder at the end. With `--apply` the files the program changed are
//! written back onto the workspace under the sandbox's rules (never `.git/`, links or the
//! safety floor's paths).

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::Context;
use clap::{Args, ValueEnum};
use imperium_config::Paths;
use imperium_limits::Caps;
use imperium_sandbox::{
    ApplyOptions, Backend, Bubblewrap, Container, CopyOptions, EnvSpec, ExecOptions, FinishOptions,
    HostPaths, Outcome, PrepareOptions, Probe, RunRoot, SandboxSpec, Seatbelt, build_environment,
    canonical_path, default_path_dirs, execute, folder_size, host_limits, sweep,
};
use serde::Serialize;

/// Exit code when the sandbox could not be made (the reason is on stderr).
const COULD_NOT_MAKE: i32 = 125;

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Switch {
    Off,
    On,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum BackendChoice {
    Auto,
    Bwrap,
    /// A container made from `isolation.container_image`.
    Container,
}

#[derive(Debug, Args)]
pub struct ExecArgs {
    /// The folder to copy into the sandbox (default: the current folder). The current folder
    /// must be inside it.
    #[arg(long)]
    workspace: Option<PathBuf>,
    /// Share the host's network whole (off by default). With it on, the host's abstract Unix
    /// sockets (an X11 display's, a D-Bus bus's) become reachable too, since they belong to the
    /// network namespace rather than to a file.
    #[arg(long, value_enum, default_value = "off")]
    network: Switch,
    /// A read-only grant for a tool chain (repeatable). Floored paths are refused.
    #[arg(long = "read")]
    read: Vec<PathBuf>,
    /// Pass one environment variable through (repeatable). Secret-shaped names are refused.
    #[arg(long = "env")]
    env: Vec<String>,
    /// Leave matching paths out of the copy (repeatable).
    #[arg(long = "exclude")]
    exclude: Vec<String>,
    /// Copy one file the secret patterns would leave out (repeatable; no globs).
    #[arg(long = "include-secret")]
    include_secret: Vec<PathBuf>,
    /// Refuse a larger workspace, in MiB.
    #[arg(long, default_value_t = 2048)]
    max_copy_mb: u64,
    /// How far the run folder may grow past its size after the copy, in MiB. One file is held to
    /// it as it is written (`RLIMIT_FSIZE`); the folder's total is read every two seconds,
    /// counting at least 4 KiB for each file and folder, so a command can pass it by what it
    /// writes in between. A folder in the run the command made unreadable stops it as past the
    /// cap.
    #[arg(long, default_value_t = 4096)]
    disk_mb: u64,
    /// Narrow the memory cap, in MiB (never raised past the user's `limits.commands`).
    #[arg(long)]
    memory_mb: Option<u64>,
    /// Narrow the process cap (never raised past the user's `limits.commands`).
    #[arg(long)]
    processes: Option<u32>,
    /// The command's time limit, in seconds.
    #[arg(long, default_value_t = 600)]
    timeout_s: u64,
    /// Which backend to use (`auto`: the one of this OS).
    #[arg(long, value_enum, default_value = "auto")]
    backend: BackendChoice,
    /// After the command, write the copy's changes back onto the workspace.
    #[arg(long)]
    apply: bool,
    /// The program and its arguments (no shell unless you write one).
    #[arg(last = true, required = true, num_args = 1..)]
    command: Vec<OsString>,
}

/// The run root: `$XDG_CACHE_HOME/imperium-sandbox` and its platform equivalents.
fn run_root() -> anyhow::Result<RunRoot> {
    RunRoot::default_path()
        .map(RunRoot::new)
        .context("no cache folder to keep sandbox runs in (set XDG_CACHE_HOME or HOME)")
}

fn host_paths(paths: &Paths, root: &RunRoot) -> HostPaths {
    HostPaths::from_environment(
        paths.config_dir().to_path_buf(),
        paths.data_dir().to_path_buf(),
        root.path().to_path_buf(),
    )
}

fn say(text: impl std::fmt::Display) {
    eprintln!("imperium sandbox: {text}");
}

fn could_not_make(text: impl std::fmt::Display) -> i32 {
    say(text);
    COULD_NOT_MAKE
}

/// The user's caps for a command, narrowed (never widened) by what the caller asked for.
fn caps(memory_mb: Option<u64>, processes: Option<u32>) -> Caps {
    let paths = Paths::from_env().ok();
    let effective = paths
        .as_ref()
        .and_then(|paths| {
            let config = imperium_config::load(paths, None, std::env::vars()).ok()?;
            let settings = config.settings().ok()?;
            Some(
                settings
                    .limits
                    .effective(imperium_config::ram_for(settings.hardware.ram_mb)),
            )
        })
        .unwrap_or_else(|| {
            imperium_config::LimitsSettings::default().effective(imperium_config::ram_for(None))
        })
        .commands;
    let memory = memory_mb
        .map(|mb| mb.saturating_mul(1 << 20))
        .map_or(effective.memory_bytes, |asked| {
            asked.min(effective.memory_bytes)
        });
    let processes_now =
        processes.map_or(effective.processes, |asked| asked.min(effective.processes));
    let tasks = if processes_now < effective.processes {
        // `pids.max` counts threads: sixteen to a process, as the settings' default does.
        processes_now.saturating_mul(16).min(effective.tasks)
    } else {
        effective.tasks
    };
    Caps {
        memory_bytes: Some(memory),
        processes: Some(processes_now),
        tasks: Some(tasks),
        cpu_percent: effective.cpu_percent,
    }
}

/// This machine's backend, and the bubblewrap program it runs, if it is that one. `auto` takes the
/// backend headless runs use: bubblewrap on Linux, Seatbelt on macOS, the AppContainer on Windows.
struct Found {
    backend: Box<dyn Backend>,
    bubblewrap: Option<PathBuf>,
    /// The bubblewrap came from `PATH`, not from a system path.
    from_path: bool,
}

fn discover(root: &RunRoot, choice: BackendChoice, untrusted: &[&Path]) -> anyhow::Result<Found> {
    #[cfg(windows)]
    if matches!(choice, BackendChoice::Auto) {
        // The launcher is this command again: `exec` hands its arguments over first thing.
        let launcher = (
            std::env::current_exe().context("finding this program")?,
            ["sandbox", "exec", "--"].map(OsString::from).to_vec(),
        );
        return Ok(Found {
            backend: Box::new(imperium_sandbox::AppContainer::new(root.clone(), launcher)),
            bubblewrap: None,
            from_path: false,
        });
    }
    if cfg!(target_os = "macos") && matches!(choice, BackendChoice::Auto) {
        return Ok(Found {
            backend: Box::new(Seatbelt::discover(root.clone())),
            bubblewrap: None,
            from_path: false,
        });
    }
    // `exec` makes the container backend itself ([`container`]); `auto` never picks it.
    let (BackendChoice::Auto | BackendChoice::Bwrap | BackendChoice::Container) = choice;
    // A bubblewrap the project could have put there is never run.
    let backend = Bubblewrap::discover_excluding(root.clone(), untrusted);
    Ok(Found {
        bubblewrap: backend.program().map(Path::to_path_buf),
        from_path: backend.program_is_from_path(),
        backend: Box::new(backend),
    })
}

/// The container backend, from the user's own configuration (never the project's), or why it is
/// refused.
fn container(paths: &Paths, caps: Caps, untrusted: &[&Path]) -> Result<Found, String> {
    if cfg!(windows) {
        return Err("the container sandbox needs Linux or macOS".to_owned());
    }
    let config = imperium_config::load(paths, None, std::env::vars())
        .map_err(|error| format!("reading the configuration: {error}"))?;
    let settings = config
        .settings()
        .map_err(|error| format!("reading the configuration: {error}"))?;
    if settings.daemon.server {
        return Err("the container sandbox is refused on a server (daemon.server)".to_owned());
    }
    // The built-in default image is not the user's choice of one.
    let chosen = config
        .explain("isolation.container_image")
        .and_then(|explained| explained.source)
        .is_some_and(|source| !matches!(source, imperium_config::Source::Default));
    if !chosen || settings.isolation.container_image.is_empty() {
        return Err("isolation.container_image is not set in your configuration".to_owned());
    }
    Ok(Found {
        backend: Box::new(Container::discover(
            &settings.isolation.container_runtime,
            &settings.isolation.container_image,
            caps,
            untrusted,
        )),
        bubblewrap: None,
        from_path: false,
    })
}

/// `imperium sandbox exec`. Returns the exit code to leave with.
pub fn exec(args: ExecArgs) -> anyhow::Result<i32> {
    #[cfg(windows)]
    if let Some(code) = imperium_sandbox::run_if_launcher(&args.command) {
        return Ok(code);
    }
    let paths = Paths::from_env()?;
    let root = run_root()?;
    let _ = sweep(&root);
    let cwd = std::env::current_dir().context("reading the current folder")?;
    let workspace = args.workspace.clone().unwrap_or_else(|| cwd.clone());
    let untrusted = [workspace.as_path(), cwd.as_path()];
    let in_container = matches!(args.backend, BackendChoice::Container);
    let found = if in_container {
        let caps = caps(args.memory_mb, args.processes);
        match container(&paths, caps, &untrusted) {
            Ok(found) => found,
            Err(reason) => return Ok(could_not_make(reason)),
        }
    } else {
        discover(&root, args.backend, &untrusted)?
    };
    if let Probe::Unavailable(reason) = found.backend.probe() {
        return Ok(could_not_make(format!(
            "no sandbox is available here: {reason}"
        )));
    }
    if found.from_path
        && let Some(program) = &found.bubblewrap
    {
        say(format!(
            "using bubblewrap at {}, not at a system path",
            program.display()
        ));
    }

    let prepared = match imperium_sandbox::prepare(&PrepareOptions {
        host: host_paths(&paths, &root),
        workspace,
        root,
        copy: CopyOptions {
            max_bytes: args.max_copy_mb.saturating_mul(1 << 20),
            exclude: args.exclude.clone(),
            include_secret: args.include_secret.clone(),
            open_hook: None,
        },
        read_grants: args.read.clone(),
    }) {
        Ok(prepared) => prepared,
        Err(error) => return Ok(could_not_make(error)),
    };

    let run_paths = prepared.run.paths().clone();
    // The current folder, mapped to the same place in the copy.
    let relative = match canonical_path(&cwd).ok().and_then(|cwd| {
        cwd.strip_prefix(&prepared.workspace)
            .map(Path::to_path_buf)
            .ok()
    }) {
        Some(relative) => relative,
        None => {
            return Ok(could_not_make(format!(
                "the current folder is not inside the workspace {}",
                prepared.workspace.display()
            )));
        }
    };
    let mut path_dirs = default_path_dirs();
    for grant in &prepared.read_grants {
        let bin = grant.join("bin");
        path_dirs.push(if bin.is_dir() { bin } else { grant.clone() });
    }
    let environment = build_environment(
        &EnvSpec {
            path_dirs: &path_dirs,
            home: &run_paths.home,
            tmp: &run_paths.tmp,
            pass_through: &args.env,
            api_key_env: None,
        },
        &|name| std::env::var_os(name),
    );
    let environment = match environment {
        Ok(environment) => environment,
        Err(error) => return Ok(could_not_make(error)),
    };

    let mut command = args.command.clone();
    let program = command.remove(0);
    let mut spec = SandboxSpec::new(run_paths, program, command);
    spec.cwd = spec.run.workspace.join(relative);
    spec.env = environment;
    spec.network = matches!(args.network, Switch::On);
    spec.read_grants = prepared.read_grants.clone();
    spec.disk_cap_bytes = args.disk_mb.saturating_mul(1 << 20);

    let launcher = std::env::current_exe()
        .ok()
        .map(|exe| (exe, vec![OsString::from("limit")]));
    let (limits, notes) = match host_limits(launcher) {
        Ok(limits) => limits,
        Err(error) => return Ok(could_not_make(error)),
    };
    for note in notes {
        say(format!("caps: {note}"));
    }
    // The poll's own count of the copy, so the growth allowed is measured the way it is polled.
    let start = folder_size(&spec.run.folder);
    if let Some(unreadable) = &start.unreadable {
        return Ok(could_not_make(format!(
            "the run folder cannot be measured: {} is unreadable",
            unreadable.display()
        )));
    }
    let options = ExecOptions {
        caps: caps(args.memory_mb, args.processes),
        timeout: Duration::from_secs(args.timeout_s),
        disk_total_bytes: Some(start.bytes.saturating_add(spec.disk_cap_bytes)),
        label: spec.program.to_string_lossy().into_owned(),
        ..ExecOptions::default()
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting the runtime")?;
    let ended = runtime.block_on(async {
        let run = execute(&limits, found.backend.as_ref(), &spec, &options);
        if !in_container {
            return Some(run.await);
        }
        // A container outlives this process, so an interrupt is caught to remove it.
        tokio::select! {
            biased;
            Ok(()) = tokio::signal::ctrl_c() => None,
            executed = run => Some(executed),
        }
    });
    let executed = match ended {
        Some(Ok(executed)) => executed,
        Some(Err(error)) => return Ok(could_not_make(error)),
        None => {
            found.backend.stop(&spec);
            say("interrupted");
            return Ok(130);
        }
    };
    if !executed.not_enforced.is_empty() {
        say(format!(
            "caps not enforced on this machine: {}",
            executed.not_enforced.join(", ")
        ));
    }
    match &executed.outcome {
        Outcome::Exited(_) => {}
        Outcome::TimedOut => say(format!("stopped: it ran past {} s", args.timeout_s)),
        Outcome::Limited { limit, value, peak } => {
            say(format!(
                "stopped: the {limit} cap ({value}) was reached (peak {peak})"
            ));
        }
        Outcome::DiskLimit(limit) => match &limit.unreadable {
            Some(unreadable) => say(format!(
                "stopped: {} in the run folder cannot be read, so the disk cap cannot be held",
                unreadable.display()
            )),
            None => say(format!(
                "stopped: the run folder grew past its disk cap ({} bytes)",
                limit.value_bytes
            )),
        },
    }

    let finished = prepared.finish(&FinishOptions {
        apply: args.apply,
        apply_options: ApplyOptions::default(),
        ..FinishOptions::default()
    });
    match finished {
        Ok(finished) => {
            let changes = finished.extraction.changes.len();
            if changes > 0 || !finished.extraction.refused.is_empty() {
                say(format!(
                    "{changes} changed, {} refused{}",
                    finished.extraction.refused.len(),
                    if args.apply {
                        ""
                    } else {
                        " (not applied; use --apply)"
                    }
                ));
            }
            if let Some(applied) = finished.applied {
                for conflict in &applied.conflicts {
                    say(format!(
                        "conflict, left alone: {} ({})",
                        conflict.path, conflict.reason
                    ));
                }
                say(format!("applied {} paths", applied.applied.len()));
            }
        }
        Err(error) => say(format!("could not read the changes back: {error}")),
    }
    Ok(executed.exit_code())
}

#[derive(Serialize)]
struct Status {
    os: &'static str,
    run_root: Option<PathBuf>,
    backend: &'static str,
    /// The bubblewrap program in use.
    program: Option<PathBuf>,
    available: bool,
    version: Option<String>,
    reason: Option<String>,
    stale_runs_removed: usize,
}

/// `imperium sandbox status`: the backend this machine has and why not, if it has none.
pub fn status(json: bool) -> anyhow::Result<()> {
    let root = run_root().ok();
    let swept = root
        .as_ref()
        .and_then(|root| sweep(root).ok())
        .map_or(0, |swept| swept.removed.len());
    let probed = root.clone().unwrap_or_else(|| RunRoot::new(PathBuf::new()));
    let found = discover(&probed, BackendChoice::Auto, &[])?;
    let probe = if root.is_some() {
        found.backend.probe()
    } else {
        Probe::Unavailable(imperium_sandbox::ProbeReason::Other(
            "no cache folder to keep runs in".to_owned(),
        ))
    };
    let (available, version, reason) = match probe {
        Probe::Available { version, .. } => (true, version, None),
        Probe::Unavailable(reason) => (false, None, Some(reason.to_string())),
    };
    let status = Status {
        os: std::env::consts::OS,
        run_root: root.map(|root| root.path().to_path_buf()),
        backend: found.backend.name(),
        program: found.bubblewrap,
        available,
        version,
        reason,
        stale_runs_removed: swept,
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }
    println!("platform: {}", status.os);
    println!(
        "run folders: {}",
        status
            .run_root
            .as_ref()
            .map_or_else(|| "none".to_owned(), |path| path.display().to_string())
    );
    match (&status.reason, status.available) {
        (None, true) => println!(
            "backend: {}{}{}",
            status.backend,
            status
                .version
                .as_ref()
                .map_or_else(String::new, |version| format!(" {version}")),
            status
                .program
                .as_ref()
                .map_or_else(String::new, |program| format!(" ({})", program.display()))
        ),
        (reason, _) => {
            println!(
                "backend: none ({})",
                reason.as_deref().unwrap_or("unavailable")
            );
            if !status.available {
                bail_hint();
            }
        }
    }
    if status.stale_runs_removed > 0 {
        println!("removed {} stale run folders", status.stale_runs_removed);
    }
    Ok(())
}

fn bail_hint() {
    println!("commands run in a throwaway sandbox only where a backend is available");
}
