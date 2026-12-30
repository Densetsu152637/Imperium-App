//! The pinned release and the setup plan: mode, version, image and the pip requirements, and
//! what the command line and the daemon both show and check before setup or removal.

use super::record::{Managed, root};
use super::resolve::Launch;
use crate::hardware::Hardware;
use crate::wsl::Distro;
use imperium_config::VllmSettings;
use serde::Deserialize;
use serde::Serialize;
use std::path::Path;

/// The command name used when the user has not chosen one.
pub const DEFAULT_COMMAND: &str = "vllm";
pub(super) fn pinned(key: &str) -> &'static str {
    include_str!("../../../../runtimes/vllm.env")
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .map(str::trim)
        .unwrap_or_else(|| panic!("runtimes/vllm.env sets {key}"))
}

/// The vLLM release installed, pinned in `runtimes/vllm.env`.
pub fn pinned_version() -> &'static str {
    pinned("VLLM_VERSION")
}

/// The Docker image used, pinned in `runtimes/vllm.env`.
pub fn pinned_image() -> &'static str {
    pinned("VLLM_DOCKER_IMAGE")
}

/// The Python the virtual environment is made with.
pub fn pinned_python() -> &'static str {
    pinned("VLLM_PYTHON")
}

/// How vLLM is provided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Venv,
    Docker,
    /// A virtual environment inside a WSL2 distribution, for a Windows daemon.
    Wsl,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Venv => "venv",
            Mode::Docker => "docker",
            Mode::Wsl => "wsl",
        }
    }

    /// The mode named `name` (`venv`, `docker` or `wsl`).
    pub fn from_name(name: &str) -> Option<Mode> {
        [Mode::Venv, Mode::Docker, Mode::Wsl]
            .into_iter()
            .find(|mode| mode.name() == name)
    }

    /// Whether this mode can be set up by a daemon in server mode (`server`) on this system
    /// (`windows`, `linux`), and why not. Server mode is refused first, on every platform.
    pub fn check_host(self, server: bool, windows: bool, linux: bool) -> Result<(), String> {
        self.allowed(server)?;
        if self == Mode::Wsl {
            if !windows {
                return Err(
                    "--wsl is for Imperium running on Windows; on Linux, or inside WSL2, run \
                     this without it"
                        .to_string(),
                );
            }
        } else if !linux {
            return Err(
                "vLLM runs on Linux, including WSL2; on Windows run `imperium runtime vllm \
                 setup --wsl` to set it up inside a WSL2 distribution (or run this inside WSL2, \
                 on a Linux machine, or use a remote vLLM endpoint)"
                    .to_string(),
            );
        }
        Ok(())
    }

    /// Whether this mode may be set up or started by a daemon in server mode (`server`,
    /// `daemon.server`): Docker mode starts sibling containers through the Docker socket, which
    /// is root on the host, so a server refuses it ([`DOCKER_ON_SERVER`]).
    pub fn allowed(self, server: bool) -> Result<(), String> {
        if server && self == Mode::Docker {
            Err(DOCKER_ON_SERVER.to_string())
        } else {
            Ok(())
        }
    }
}

/// Why Docker mode is refused in server mode.
pub const DOCKER_ON_SERVER: &str = "vLLM in Docker is unavailable on a server (daemon.server): it \
     needs the Docker socket, which is root on the host; run vLLM as its own compose service \
     (docker-compose.vllm.yml) or in a virtual environment instead";

/// What the user asked to set up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub mode: Mode,
    pub version: String,
    pub image: String,
    pub python: String,
    /// The WSL2 distribution, in WSL mode: `runtime.vllm.wsl_distro` when set, else chosen by
    /// the caller (the default distro) before [`setup`].
    pub distro: Option<String>,
}

impl Plan {
    /// A plan from the settings (`runtime.vllm.version`, `runtime.vllm.docker_image`), or the
    /// pinned values where they are empty; `version` overrides the setting.
    pub fn new(mode: Mode, settings: &VllmSettings, version: Option<&str>) -> Result<Self, String> {
        let pick = |chosen: Option<&str>, setting: &str, pinned: &str| {
            chosen
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .or_else(|| Some(setting.trim()).filter(|text| !text.is_empty()))
                .unwrap_or(pinned)
                .to_string()
        };
        // `--version` is for the virtual environment; the image names a Docker setup's release.
        let version = if mode == Mode::Docker { None } else { version };
        let plan = Plan {
            mode,
            version: pick(version, &settings.version, pinned_version()),
            image: pick(None, &settings.docker_image, pinned_image()),
            python: pinned_python().to_string(),
            distro: Some(settings.wsl_distro.trim())
                .filter(|name| mode == Mode::Wsl && !name.is_empty())
                .map(str::to_string),
        };
        if let Some(distro) = &plan.distro {
            crate::wsl::valid_distro(distro)?;
        }
        valid_version(&plan.version)?;
        valid_image(&plan.image)?;
        Ok(plan)
    }

    /// In WSL mode, the distribution to set up in: the configured one, else the default one,
    /// among `distros` (`wsl.exe -l -v`); it must be WSL2.
    pub fn choose_distro(&mut self, distros: &[Distro]) -> Result<(), String> {
        let chosen = crate::wsl::choose_distro(distros, self.distro.as_deref().unwrap_or(""))?;
        self.distro = Some(chosen.name);
        Ok(())
    }

    /// Everything to show before asking, one line each: [`Self::requirements`], what was found in
    /// `hardware`, the problems known about it, the names of the installer variables set here
    /// and where it is installed.
    pub fn preview(
        &self,
        hardware: &Hardware,
        forwarding_problem: Option<String>,
        variables: &[String],
        data_dir: &Path,
    ) -> Vec<String> {
        let mut lines = self.requirements();
        if hardware.gpus.is_empty() {
            lines.push(
                "no GPU was detected on this machine; vLLM needs one to serve a model".into(),
            );
        }
        for gpu in &hardware.gpus {
            lines.push(format!(
                "detected {} ({}), {:.0} MiB",
                gpu.name,
                gpu.vendor,
                gpu.vram_total_bytes as f64 / (1024.0 * 1024.0)
            ));
        }
        let nvidia = hardware.gpus.iter().any(|gpu| gpu.vendor == "nvidia");
        if self.mode == Mode::Wsl {
            if !nvidia {
                lines.push(
                    "no NVIDIA GPU was detected; vLLM in WSL2 needs one (setup checks that \
                     nvidia-smi works inside the distribution)"
                        .into(),
                );
            }
            if let Some(problem) = forwarding_problem {
                lines.push(format!("warning: {problem}"));
            }
        }
        if self.mode == Mode::Venv {
            if !nvidia {
                lines.push(
                    "the PyPI build of vLLM targets NVIDIA CUDA; on AMD or Intel use --docker \
                     with runtime.vllm.docker_image set to a build for your GPU"
                        .into(),
                );
            }
            if !variables.is_empty() {
                lines.push(format!(
                    "these variables are set here and apply to the install: {}",
                    variables.join(", ")
                ));
            }
        }
        lines.push(match &self.distro {
            Some(distro) => format!(
                "where: inside the WSL2 distribution {distro}, under ~/{}",
                crate::wsl::HOME_SUBDIR
            ),
            None => format!("where: {}", root(data_dir).display()),
        });
        lines
    }

    /// What setting up costs and needs, one line each, to show before asking.
    pub fn requirements(&self) -> Vec<String> {
        match self.mode {
            Mode::Venv => vec![
                format!(
                    "creates a Python {} environment with vLLM {} (installed by uv from PyPI; uv may also download Python {})",
                    self.python, self.version, self.python
                ),
                "downloads and uses about 10 to 15 GiB of disk: PyTorch, CUDA libraries and vLLM"
                    .into(),
                "needs Linux or WSL2 and an NVIDIA GPU with a CUDA 12 driver; vLLM keeps the \
                 whole model in GPU memory"
                    .into(),
                "needs uv (https://docs.astral.sh/uv/) on PATH".into(),
            ],
            Mode::Wsl => vec![
                format!(
                    "creates a Python {} environment with vLLM {} inside the WSL2 distribution {} \
                     (installed by uv from PyPI; uv may also download Python {})",
                    self.python,
                    self.version,
                    self.distro.as_deref().unwrap_or("(the default one)"),
                    self.python
                ),
                "downloads and uses about 10 to 15 GiB of disk inside the distribution's virtual \
                 disk: PyTorch, CUDA libraries and vLLM"
                    .into(),
                "needs WSL2 and an NVIDIA GPU with a Windows driver that supports WSL (CUDA 12); \
                 vLLM keeps the whole model in GPU memory"
                    .into(),
                "needs uv (https://docs.astral.sh/uv/) installed inside the distribution; \
                 Imperium does not install it"
                    .into(),
                "vLLM listens on 127.0.0.1 inside WSL2 and the daemon reaches it through WSL2's \
                 localhost forwarding"
                    .into(),
            ],
            Mode::Docker => vec![
                format!("pulls the Docker image {}", self.image),
                "downloads and uses about 10 to 20 GiB of disk".into(),
                "needs Linux or WSL2, Docker, and for NVIDIA GPUs the NVIDIA Container Toolkit; \
                 for AMD or Intel set runtime.vllm.docker_image to a build for that GPU"
                    .into(),
            ],
        }
    }
}

/// Names (never values) of the `UV_*` and `PIP_*` variables among `vars`: they change where `uv`
/// installs from and apply to the setup.
pub fn installer_variables(vars: impl Iterator<Item = (String, String)>) -> Vec<String> {
    let mut names: Vec<String> = vars
        .map(|(name, _)| name)
        .filter(|name| name.starts_with("UV_") || name.starts_with("PIP_"))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// How removing `record` takes it away, to show before asking.
pub fn removal_target(record: &Managed, data_dir: &Path) -> String {
    match (&record.mode, &record.image, &record.distro) {
        (Mode::Docker, Some(image), _) => format!("by removing the Docker image {image}"),
        (Mode::Wsl, _, Some(distro)) => format!(
            "from inside the WSL2 distribution {distro} (~/{}/{})",
            crate::wsl::HOME_SUBDIR,
            record.version
        ),
        _ => format!("under {}", root(data_dir).display()),
    }
}

/// What the daemon starts `vllm:` models with, in words.
pub fn describe_launch(launch: &Launch, windows: bool) -> String {
    match launch {
        Launch::Command(program) if windows => format!(
            "the command {}, which cannot run on Windows (run `imperium runtime vllm setup \
             --wsl`); vLLM models are unavailable",
            program.display()
        ),
        Launch::Command(program) => format!("the command {}", program.display()),
        Launch::Docker { image, .. } => format!("Docker image {image}"),
        Launch::Wsl {
            distro, program, ..
        } => format!("{program} inside the WSL2 distribution {distro}"),
    }
}

/// A vLLM version as pip writes it: letters, digits and `.+!_-`, not starting with `-`.
pub(super) fn valid_version(version: &str) -> Result<(), String> {
    let ok = !version.is_empty()
        && version.len() <= 64
        && !version.starts_with(['-', '.'])
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".+!_-".contains(c));
    ok.then_some(())
        .ok_or_else(|| format!("{version:?} is not a vLLM version such as 0.11.0"))
}

/// A Docker image reference: no spaces, not an option, only the characters references use.
pub(super) fn valid_image(image: &str) -> Result<(), String> {
    let ok = !image.is_empty()
        && image.len() <= 200
        && !image.starts_with('-')
        && image
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "./:_@-".contains(c));
    ok.then_some(())
        .ok_or_else(|| format!("{image:?} is not a Docker image such as vllm/vllm-openai:v0.11.0"))
}
