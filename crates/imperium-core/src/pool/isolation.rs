//! Where the commands of a pool session run: the throwaway sandbox on Linux, a container on
//! Windows and macOS, never the OS tier and never this computer unconfined. Where neither is
//! there the task is refused with the reason; `pool.infer` does not need either. No image is
//! pulled, and there is no network.

use std::ffi::OsString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::time::Duration;

use imperium_limits::{Caps, Limits};
use imperium_sandbox::{
    Backend, Bubblewrap, EnvSpec, ExecOptions, Outcome, Probe, RunPaths, RunRoot, SandboxSpec,
    SecretEnv, build_environment, default_path_dirs, execute, host_limits,
};

use std::sync::Arc;

use super::grants::Grants;
use super::session::Commands;

/// How long one command may run.
const COMMAND_TIME: Duration = Duration::from_secs(600);
/// Most output of one walk command; the sandbox tier keeps as much.
const WALK_OUTPUT: u64 = 8 << 20;
/// Most the run folder may hold.
const DISK: u64 = 4 << 30;

/// What a machine can isolate a task with.
pub(super) enum Isolation {
    Sandbox(Box<Bubblewrap>, Box<Limits>),
    Container { runtime: String, image: String },
}

/// The `pool` cap: half of this computer's memory and cores.
fn half() -> (u64, usize) {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    // Unreadable memory gives no memory to the pool.
    let memory = sysinfo::System::new().map_or(0, |mut system| {
        system.refresh_memory();
        system.total_memory()
    });
    (memory / 2, (cores / 2).max(1))
}

fn has_image(runtime: &str, image: &str) -> bool {
    std::process::Command::new(runtime)
        .args(["image", "inspect", image])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The container tier, when `runtime` answers and already holds `image`.
pub(super) fn container(
    runtime: &str,
    image: &str,
    holds: impl Fn(&str, &str) -> bool,
) -> Result<Isolation, String> {
    let runtimes = match runtime {
        "" | "auto" => vec!["docker", "podman"],
        named => vec![named],
    };
    if image.is_empty() || image.starts_with('-') {
        return Err("this computer has no container image set for tasks".into());
    }
    runtimes
        .into_iter()
        .find(|runtime| holds(runtime, image))
        .map(|runtime| Isolation::Container {
            runtime: runtime.to_string(),
            image: image.to_string(),
        })
        .ok_or_else(|| {
            "this computer has no container runtime that holds the image for tasks".into()
        })
}

/// What this computer isolates a task with, or why it takes none. Blocks.
pub(super) fn find(runtime: &str, image: &str, root: &RunRoot) -> Result<Isolation, String> {
    if !cfg!(target_os = "linux") {
        return container(runtime, image, has_image);
    }
    let backend = Bubblewrap::discover_excluding(root.clone(), &[]);
    if let Probe::Unavailable(reason) = backend.probe() {
        return Err(format!("this computer has no sandbox for tasks: {reason}"));
    }
    let (limits, _notes) = host_limits(None).map_err(|error| error.to_string())?;
    Ok(Isolation::Sandbox(Box::new(backend), Box::new(limits)))
}

impl Isolation {
    pub(super) fn commands(
        self,
        run: RunPaths,
        task: &str,
        grants: Arc<Grants>,
        writable: bool,
    ) -> Result<Box<dyn Commands>, String> {
        match self {
            Isolation::Sandbox(backend, limits) => {
                let env = build_environment(
                    &EnvSpec {
                        path_dirs: &default_path_dirs(),
                        home: &run.home,
                        tmp: &run.tmp,
                        pass_through: &[],
                        api_key_env: None,
                    },
                    &|name| std::env::var_os(name),
                )
                .map_err(|error| error.to_string())?;
                Ok(Box::new(Sandboxed {
                    backend,
                    limits,
                    run,
                    env,
                    grants,
                }))
            }
            Isolation::Container { runtime, image } => Ok(Box::new(Contained {
                runtime,
                image,
                name: format!("imperium-pool-{task}"),
                workspace: run.workspace,
                grants,
                writable,
            })),
        }
    }
}

struct Sandboxed {
    backend: Box<Bubblewrap>,
    limits: Box<Limits>,
    run: RunPaths,
    env: Vec<(OsString, OsString)>,
    grants: Arc<Grants>,
}

impl Commands for Sandboxed {
    fn walk<'a>(
        &'a self,
        script: &'a str,
        args: &'a [String],
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>> {
        Box::pin(async move {
            let mut argv: Vec<OsString> = vec!["-c".into(), script.into(), "sh".into()];
            argv.extend(args.iter().map(OsString::from));
            // A sibling of the task's commands: the folder read-only and no secrets.
            let mut spec = SandboxSpec::new(self.run.clone(), "/bin/sh".into(), argv);
            spec.env.clone_from(&self.env);
            spec.read_only_workspace = true;
            spec.disk_cap_bytes = DISK;
            let options = ExecOptions {
                caps: Caps::default(),
                timeout: COMMAND_TIME,
                disk_total_bytes: Some(DISK),
                capture: true,
                label: "pool-walk".to_string(),
                ..ExecOptions::default()
            };
            match execute(&self.limits, self.backend.as_ref(), &spec, &options).await {
                Ok(done) if done.exit_code() == 0 => Ok(done.stdout),
                _ => Err("the walk of the folder failed".to_string()),
            }
        })
    }

    fn run<'a>(&'a self, command: &'a str) -> Pin<Box<dyn Future<Output = String> + Send + 'a>> {
        Box::pin(async move {
            let mut spec = SandboxSpec::new(
                self.run.clone(),
                "/bin/sh".into(),
                vec!["-c".into(), command.into()],
            );
            spec.env.clone_from(&self.env);
            spec.secret_env = SecretEnv(
                self.grants
                    .env()
                    .into_iter()
                    .map(|(name, value)| (name.into(), value.into()))
                    .collect(),
            );
            spec.disk_cap_bytes = DISK;
            let (memory, cores) = half();
            let options = ExecOptions {
                caps: Caps {
                    memory_bytes: Some(memory),
                    cpu_percent: Some(u16::try_from(cores * 100).unwrap_or(u16::MAX)),
                    ..Caps::default()
                },
                timeout: COMMAND_TIME,
                disk_total_bytes: Some(DISK),
                capture: true,
                label: "pool".to_string(),
                ..ExecOptions::default()
            };
            match execute(&self.limits, self.backend.as_ref(), &spec, &options).await {
                Ok(done) => {
                    let code = match done.outcome {
                        Outcome::TimedOut => "timed out".to_string(),
                        _ => format!("exit {}", done.exit_code()),
                    };
                    said(&code, &done.stdout, &done.stderr)
                }
                Err(error) => format!("the command was not run: {error}"),
            }
        })
    }
}

fn said(code: &str, out: &[u8], err: &[u8]) -> String {
    format!(
        "{code}\n{}{}",
        String::from_utf8_lossy(out),
        String::from_utf8_lossy(err)
    )
}

struct Contained {
    runtime: String,
    image: String,
    name: String,
    workspace: PathBuf,
    grants: Arc<Grants>,
    writable: bool,
}

/// The arguments of one command: only the task's folder, read-only, no network, no pull.
pub(super) fn container_args(
    image: &str,
    name: &str,
    workspace: &Path,
    grants: &[&str],
    writable: bool,
    command: &str,
) -> Vec<String> {
    let (memory, cores) = half();
    let readonly = if writable { "" } else { ",readonly" };
    let mount = format!(
        "type=bind,source={},target=/work{readonly}",
        workspace.display()
    );
    [
        "run",
        "--rm",
        "--pull=never",
        "--network=none",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--pids-limit=512",
    ]
    .into_iter()
    .map(String::from)
    .chain([
        format!("--memory={memory}"),
        format!("--cpus={cores}"),
        format!("--name={name}"),
        "--mount".to_string(),
        mount,
        "--workdir=/work".to_string(),
    ])
    .chain(
        grants
            .iter()
            .flat_map(|name| ["-e".to_string(), (*name).to_string()]),
    )
    .chain([
        "--entrypoint=/bin/sh".to_string(),
        image.to_string(),
        "-c".to_string(),
        command.to_string(),
    ])
    .collect()
}

/// Removes the container however its command ends: killing the client leaves it running.
struct Remove<'a>(&'a str, &'a str);

impl Drop for Remove<'_> {
    fn drop(&mut self) {
        let _ = std::process::Command::new(self.0)
            .args(["rm", "-f", self.1])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

impl Commands for Contained {
    fn walk<'a>(
        &'a self,
        script: &'a str,
        args: &'a [String],
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>> {
        Box::pin(async move {
            use tokio::io::AsyncReadExt;
            // Dropped on a timeout: the container is removed with it.
            let name = format!("{}-walk", self.name);
            let _remove = Remove(&self.runtime, &name);
            let mut argv = container_args(&self.image, &name, &self.workspace, &[], false, script);
            argv.push("sh".to_string());
            argv.extend(args.iter().cloned());
            let failed = || "the walk of the folder failed".to_string();
            let mut child = tokio::process::Command::new(&self.runtime)
                .args(argv)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .map_err(|_| failed())?;
            let mut out = Vec::new();
            let pipe = child.stdout.take().ok_or_else(failed)?;
            pipe.take(WALK_OUTPUT)
                .read_to_end(&mut out)
                .await
                .map_err(|_| failed())?;
            if out.len() as u64 == WALK_OUTPUT {
                return Ok(out);
            }
            match child.wait().await {
                Ok(status) if status.success() => Ok(out),
                _ => Err(failed()),
            }
        })
    }

    fn run<'a>(&'a self, command: &'a str) -> Pin<Box<dyn Future<Output = String> + Send + 'a>> {
        Box::pin(async move {
            let _remove = Remove(&self.runtime, &self.name);
            let grants = self.grants.env();
            // The values travel in the client's environment; the command line has the names.
            let names: Vec<&str> = grants.iter().map(|(name, _)| name.as_str()).collect();
            let mut client = tokio::process::Command::new(&self.runtime);
            let output = client
                .args(container_args(
                    &self.image,
                    &self.name,
                    &self.workspace,
                    &names,
                    self.writable,
                    command,
                ))
                .envs(grants.iter().map(|(name, value)| (name, value)))
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn();
            let output = async {
                let mut child = output?;
                let (out, err) = (child.stdout.take(), child.stderr.take());
                let (out, err) = tokio::join!(bounded(out), bounded(err));
                let status = child.wait().await?;
                Ok::<_, std::io::Error>((status, out?, err?))
            };
            match tokio::time::timeout(COMMAND_TIME, output).await {
                Ok(Ok((status, stdout, stderr))) => {
                    let code = format!("exit {}", status.code().unwrap_or(-1));
                    said(&code, &stdout, &stderr)
                }
                Ok(Err(error)) => format!("the command was not run: {error}"),
                Err(_) => "timed out".to_string(),
            }
        })
    }
}

/// What one stream of a command may leave in this process's memory.
const RUN_OUTPUT: u64 = 4 * 1024 * 1024;

/// The first [`RUN_OUTPUT`] bytes of `pipe`; the rest is read and dropped, so the command ends.
async fn bounded(pipe: Option<impl tokio::io::AsyncRead + Unpin>) -> std::io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut kept = Vec::new();
    if let Some(mut pipe) = pipe {
        (&mut pipe).take(RUN_OUTPUT).read_to_end(&mut kept).await?;
        tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await?;
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_runtime_or_the_image_a_task_is_refused_with_that_reason() {
        let refused = container("auto", "image", |_, _| false);
        assert!(refused.is_err_and(|why| why.contains("container runtime")));
        let refused = container("docker", "", |_, _| true);
        assert!(refused.is_err_and(|why| why.contains("image")));
    }

    #[test]
    fn a_container_sees_the_task_folder_only_and_has_no_network_and_pulls_nothing() {
        let args = container_args(
            "img",
            "n",
            Path::new("/task"),
            &["FOO_API_KEY"],
            false,
            "ls",
        );
        assert!(args.windows(2).any(|w| w == ["-e", "FOO_API_KEY"]));
        assert!(args.contains(&"--network=none".to_string()));
        assert!(args.contains(&"--pull=never".to_string()));
        assert_eq!(args.iter().filter(|arg| *arg == "--mount").count(), 1);
        assert!(
            args.iter()
                .any(|arg| arg.ends_with("target=/work,readonly"))
        );
    }

    #[tokio::test]
    async fn only_the_start_of_a_long_output_is_kept() {
        let program = if cfg!(windows) { "cmd" } else { "sh" };
        let flag = if cfg!(windows) { "/c" } else { "-c" };
        let script = if cfg!(windows) {
            "for /l %i in (1,1,20000) do @echo 0123456789abcdef"
        } else {
            "head -c 5000000 /dev/zero; head -c 5000000 /dev/zero >&2"
        };
        let mut command = tokio::process::Command::new(program);
        command
            .args([flag, script])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let (out, err) = (child.stdout.take(), child.stderr.take());
        let (out, err) = tokio::join!(bounded(out), bounded(err));
        let (out, err) = (out.unwrap(), err.unwrap());
        let status = child.wait().await.unwrap();
        assert!(status.success());
        assert!(out.len() as u64 <= RUN_OUTPUT && err.len() as u64 <= RUN_OUTPUT);
        assert!(!out.is_empty());
    }
}
