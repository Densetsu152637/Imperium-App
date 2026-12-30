//! The managed vLLM environment: a `uv` virtual environment with a pinned vLLM, or the official
//! Docker image, set up only when the user asks (`imperium runtime vllm setup`), never by itself.
//!
//! Layout, under `<data dir>/runtimes/vllm`:
//!
//! - `managed.json`: what was set up (mode, version, image), written last, so an interrupted
//!   setup leaves no record of a half-made environment.
//! - `<version>/venv`: the virtual environment (venv mode).
//!
//! WSL mode (native Windows) makes the same environment inside a WSL2 distribution, under
//! `~/.local/share/imperium/runtimes/vllm/<version>/venv` in the distro's own filesystem; the
//! record then also names the distro and the environment's Linux path, and every command is
//! `wsl.exe -d <distro> --exec ...` ([`crate::wsl`]).
//!
//! Every command runs without a shell through a [`Runner`], so tests use a fake one; the real
//! one ([`SystemRunner`]) merges the command's output, cuts it into short lines, and the lines
//! are shown with URL credentials and Hugging Face tokens masked ([`redact`]). No secret is
//! passed on a command line or written to `managed.json`.
//!
//! The daemon asks [`resolve`] which `vllm` to start: a `runtime.vllm.command` that is set (even
//! to `vllm`, which forces `PATH`) wins, then the managed environment, then `vllm` on `PATH`.
//! Docker mode starts each model in its own container ([`docker_run_args`]) that is removed when
//! the model stops, and containers a killed daemon left are swept at the next start
//! ([`sweep_stale_containers`]). The commands inherit the caller's environment, so `UV_*`,
//! `PIP_*` and proxy variables apply to the install (and `uv` may download a Python of its own).

mod containers;
mod docker;
mod plan;
mod record;
mod resolve;
mod runner;
mod setup;
mod status;
#[cfg(test)]
mod tests;
mod wsl_setup;
#[cfg(test)]
mod wsl_tests;

pub use containers::{
    CONTAINER_PREFIX, PID_LABEL, SCOPE_LABEL, SWEEP_TIMEOUT, container_name, fresh_container_name,
    scope, sweep_stale_containers,
};
pub use docker::docker_run_args;
pub use plan::{
    DEFAULT_COMMAND, DOCKER_ON_SERVER, Mode, Plan, describe_launch, installer_variables,
    pinned_image, pinned_python, pinned_version, removal_target,
};
pub use record::{Managed, managed, root, venv_dir, venv_program};
pub use resolve::{Launch, resolve, resolve_for};
pub(crate) use runner::run_piped;
pub use runner::{RunResult, Runner, SystemRunner, redact};
pub use setup::{Event, SetupError, check_existing, setup};
pub use status::{Status, remove, status, status_checked};
