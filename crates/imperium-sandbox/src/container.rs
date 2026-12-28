//! The container backend: one `run --rm` per command in an image the user already has.
//!
//! Only the run's `workspace/`, `home/` and `tmp/` are mounted, at their host paths, so the
//! environment and the working folder mean the same inside. Nothing is pulled. The network is off
//! unless asked, every capability is dropped, and the memory, process and CPU caps are the
//! container's own: the `imperium-limits` unit holds only the runtime's client, so stopping it
//! does not stop the container, which [`Backend::stop`] removes by name.

use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::{Command, Output},
    time::Duration,
};

use imperium_limits::Caps;

use crate::{
    Backend, PROBE_TIME_LIMIT, Probe, ProbeReason, SandboxError, SandboxSpec, output_within,
};

/// How long one removal of a container may take.
const REMOVE_TIME_LIMIT: Duration = Duration::from_secs(30);

/// What the runtime's client keeps of this process's environment: enough to find its daemon.
const CLIENT_ENV: [&str; 11] = [
    "PATH",
    "HOME",
    "USER",
    "XDG_RUNTIME_DIR",
    "XDG_CONFIG_HOME",
    "DOCKER_HOST",
    "DOCKER_CONTEXT",
    "DOCKER_CONFIG",
    "DOCKER_TLS_VERIFY",
    "DOCKER_CERT_PATH",
    "CONTAINER_HOST",
];

/// Commands run in a throwaway container.
#[derive(Clone, Debug)]
pub struct Container {
    runtime: Option<PathBuf>,
    image: String,
    caps: Caps,
    client_env: Vec<(OsString, OsString)>,
}

impl Container {
    /// `runtime` and `image` must come from the user's own configuration, never the project's.
    /// `runtime` is a bare name looked up in the absolute folders of `PATH`, or an absolute path;
    /// a program inside one of the `untrusted` folders is never run.
    #[must_use]
    pub fn discover(runtime: &str, image: &str, caps: Caps, untrusted: &[&Path]) -> Self {
        Self {
            runtime: find_runtime(runtime, std::env::var_os("PATH").as_deref(), untrusted),
            image: image.to_owned(),
            caps,
            client_env: CLIENT_ENV
                .iter()
                .filter_map(|name| Some(((*name).into(), std::env::var_os(name)?)))
                .collect(),
        }
    }

    fn client(&self, runtime: &Path) -> Command {
        let mut command = Command::new(runtime);
        command.env_clear();
        command.envs(self.client_env.iter().map(|(name, value)| (name, value)));
        command
    }

    fn ask(&self, runtime: &Path, args: &[&str]) -> Result<Output, String> {
        let output = output_within(self.client(runtime).args(args), PROBE_TIME_LIMIT)
            .map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(output)
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    }
}

fn find_runtime(name: &str, search: Option<&OsStr>, untrusted: &[&Path]) -> Option<PathBuf> {
    let trusted = |program: &Path| {
        let program = std::fs::canonicalize(program).ok()?;
        let inside = untrusted.iter().any(|folder| {
            std::fs::canonicalize(folder).is_ok_and(|folder| program.starts_with(folder))
        });
        (program.is_file() && !inside).then_some(())
    };
    let given = Path::new(name);
    if given.is_absolute() {
        return trusted(given).map(|()| given.to_path_buf());
    }
    if name.is_empty() || given.components().count() != 1 {
        return None;
    }
    std::env::split_paths(search?)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(name))
        // The path as found, not as resolved: a runtime may tell what it is from its name.
        .find(|program| trusted(program).is_some())
}

/// The name a run's container has, so that it can be removed.
fn container_name(spec: &SandboxSpec) -> String {
    let id: String = spec
        .run
        .folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    format!("imperium-sbx-{id}")
}

impl Backend for Container {
    fn name(&self) -> &'static str {
        "container"
    }

    fn probe(&self) -> Probe {
        let Some(runtime) = &self.runtime else {
            return Probe::Unavailable(ProbeReason::ContainerRuntimeMissing);
        };
        let other = |text: String| Probe::Unavailable(ProbeReason::Other(text));
        if self.image.is_empty() || self.image.starts_with('-') {
            return other(format!("`{}` is not an image name", self.image));
        }
        let version = match self.ask(runtime, &["version", "--format", "{{.Client.Version}}"]) {
            Ok(output) => String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            Err(error) => return other(format!("the container runtime does not answer: {error}")),
        };
        if let Err(error) = self.ask(runtime, &["image", "inspect", &self.image]) {
            return other(format!(
                "the image {} is not present locally (nothing is pulled): {}",
                self.image,
                error.lines().last().unwrap_or_default()
            ));
        }
        Probe::Available {
            backend: self.name().to_owned(),
            version: Some(version),
        }
    }

    fn command(&self, spec: &SandboxSpec) -> Result<Command, SandboxError> {
        let runtime = self
            .runtime
            .as_deref()
            .ok_or_else(|| SandboxError::Invalid("container runtime missing".to_owned()))?;
        if self.image.is_empty() || self.image.starts_with('-') {
            return Err(SandboxError::Invalid("no container image".to_owned()));
        }
        if let Some(grant) = spec.read_grants.first() {
            return Err(SandboxError::GrantRefused {
                path: grant.clone(),
                reason: "the container sandbox mounts only the run folder".to_owned(),
            });
        }
        let mut command = self.client(runtime);
        command
            .args(["run", "--rm", "--pull", "never", "--interactive", "--name"])
            .arg(container_name(spec));
        if !spec.network {
            command.args(["--network", "none"]);
        }
        command.args(["--cap-drop", "ALL", "--security-opt", "no-new-privileges"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            // The run folder is the caller's own, so its owner is the caller.
            let meta = std::fs::metadata(&spec.run.folder)
                .map_err(|error| SandboxError::io("reading the run folder", error))?;
            command
                .arg("--user")
                .arg(format!("{}:{}", meta.uid(), meta.gid()));
        }
        if let Some(bytes) = self.caps.memory_bytes {
            command.arg(format!("--memory={bytes}"));
            command.arg(format!("--memory-swap={bytes}"));
        }
        if let Some(pids) = self.caps.tasks.or(self.caps.processes) {
            command.arg(format!("--pids-limit={pids}"));
        }
        if let Some(percent) = self.caps.cpu_percent {
            // The runtime refuses more CPUs than the machine has.
            let cores = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
            let cpus = (f64::from(percent) / 100.0).clamp(0.01, cores as f64);
            command.arg(format!("--cpus={cpus:.2}"));
        }
        if spec.disk_cap_bytes > 0 {
            command.arg(format!("--ulimit=fsize={0}:{0}", spec.disk_cap_bytes));
        }
        for dir in [&spec.run.workspace, &spec.run.home, &spec.run.tmp] {
            // `--mount` splits its value at commas.
            if dir.to_string_lossy().contains([',', '"']) {
                return Err(SandboxError::Invalid(format!(
                    "the run folder {} cannot be mounted",
                    dir.display()
                )));
            }
            let mut mount = OsString::from("type=bind,source=");
            mount.push(dir);
            mount.push(",target=");
            mount.push(dir);
            command.arg("--mount").arg(mount);
        }
        for (name, value) in &spec.env {
            let mut pair = name.clone();
            pair.push("=");
            pair.push(value);
            command.arg("--env").arg(pair);
        }
        command.arg("--workdir").arg(&spec.cwd);
        command.arg("--entrypoint").arg(&spec.program);
        command.arg(&self.image).args(&spec.args);
        Ok(command)
    }

    fn stop(&self, spec: &SandboxSpec) {
        let Some(runtime) = &self.runtime else { return };
        // There is usually nothing left to remove (`--rm`), which the runtime reports as an error.
        let _ = output_within(
            self.client(runtime)
                .args(["rm", "-f", &container_name(spec)]),
            REMOVE_TIME_LIMIT,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RunPaths;

    fn backend(runtime: Option<&str>, image: &str) -> Container {
        Container {
            runtime: runtime.map(PathBuf::from),
            image: image.to_owned(),
            caps: Caps {
                memory_bytes: Some(1024),
                processes: Some(4),
                tasks: Some(64),
                cpu_percent: Some(50),
            },
            client_env: Vec::new(),
        }
    }

    fn spec(folder: &Path) -> SandboxSpec {
        let paths = RunPaths {
            folder: folder.to_path_buf(),
            workspace: folder.join("workspace"),
            home: folder.join("home"),
            tmp: folder.join("tmp"),
        };
        let mut spec = SandboxSpec::new(paths, "sh".into(), vec!["-c".into(), "true".into()]);
        spec.env = vec![("LANG".into(), "C".into())];
        spec
    }

    fn line(command: &Command) -> String {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn the_command_confines_and_never_pulls() {
        let dir = tempfile::tempdir().unwrap();
        let backend = backend(Some("/usr/bin/docker"), "img");
        let mut spec = spec(dir.path());
        let off = line(&backend.command(&spec).unwrap());
        for part in [
            "run --rm --pull never",
            "--network none",
            "--cap-drop ALL",
            "--security-opt no-new-privileges",
            "--memory=1024",
            "--pids-limit=64",
            "--cpus=0.50",
            "--env LANG=C",
            "--entrypoint sh img -c true",
        ] {
            assert!(off.contains(part), "{part}: {off}");
        }
        assert_eq!(off.matches("--mount").count(), 3, "{off}");
        spec.network = true;
        let on = line(&backend.command(&spec).unwrap());
        assert!(!on.contains("--network"), "{on}");
        spec.read_grants = vec![dir.path().to_path_buf()];
        assert!(backend.command(&spec).is_err());
    }

    #[test]
    fn a_missing_runtime_or_image_is_refused() {
        assert_eq!(
            backend(None, "img").probe(),
            Probe::Unavailable(ProbeReason::ContainerRuntimeMissing)
        );
        assert!(
            !backend(Some("/nonexistent/docker"), "img")
                .probe()
                .is_available()
        );
        assert!(
            !backend(Some("/usr/bin/docker"), "-x")
                .probe()
                .is_available()
        );
    }

    #[test]
    fn a_runtime_from_an_untrusted_folder_is_not_run() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("docker"), "").unwrap();
        let search = dir.path().as_os_str();
        assert!(find_runtime("docker", Some(search), &[]).is_some());
        assert!(find_runtime("docker", Some(search), &[dir.path()]).is_none());
        assert!(find_runtime("./docker", Some(search), &[]).is_none());
    }
}
