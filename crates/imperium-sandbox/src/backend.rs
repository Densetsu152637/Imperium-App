//! What every OS backend takes and gives.

use std::{ffi::OsString, fmt, path::PathBuf, process::Command};

use serde::Serialize;

use crate::{SandboxError, run::RunPaths};

/// Secret variables. Its `Debug` form shows the names only.
#[derive(Clone, Default)]
pub struct SecretEnv(pub Vec<(OsString, OsString)>);

impl std::fmt::Debug for SecretEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|(name, _)| name))
            .finish()
    }
}

/// One command to run in a run's sandbox.
#[derive(Clone, Debug)]
pub struct SandboxSpec {
    /// The run's folders; only `workspace`, `home` and `tmp` are ever writable in the sandbox.
    pub run: RunPaths,
    pub program: OsString,
    pub args: Vec<OsString>,
    /// The working folder: `run.workspace`, or a folder inside it.
    pub cwd: PathBuf,
    /// The whole environment ([`crate::build_environment`]); nothing else is inherited.
    pub env: Vec<(OsString, OsString)>,
    /// Granted secrets: given to the launcher's environment, never to its arguments.
    pub secret_env: SecretEnv,
    /// Mount the workspace read-only.
    pub read_only_workspace: bool,
    /// Share the host's network whole (off by default).
    pub network: bool,
    /// Read-only grants, already checked by [`crate::check_read_grant`].
    pub read_grants: Vec<PathBuf>,
    /// The most the run folder may hold, in bytes, counted from the copy's size up.
    pub disk_cap_bytes: u64,
}

impl SandboxSpec {
    /// A command run in the run's workspace.
    #[must_use]
    pub fn new(run: RunPaths, program: OsString, args: Vec<OsString>) -> Self {
        Self {
            cwd: run.workspace.clone(),
            run,
            program,
            args,
            env: Vec::new(),
            secret_env: SecretEnv::default(),
            read_only_workspace: false,
            network: false,
            read_grants: Vec::new(),
            disk_cap_bytes: 0,
        }
    }
}

/// Why a backend is not available.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeReason {
    BubblewrapMissing,
    /// Unprivileged user namespaces are refused (AppArmor's error, for example).
    UserNamespacesRefused(String),
    SandboxExecMissing,
    ProfileRefused(String),
    /// A stage of the AppContainer launch failed.
    AppContainer {
        stage: String,
        error: String,
    },
    ContainerRuntimeMissing,
    /// Anything else, in words.
    Other(String),
}

impl fmt::Display for ProbeReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BubblewrapMissing => f.write_str("bubblewrap missing"),
            Self::UserNamespacesRefused(error) => write!(f, "user namespaces refused: {error}"),
            Self::SandboxExecMissing => f.write_str("sandbox-exec missing"),
            Self::ProfileRefused(error) => write!(f, "profile refused: {error}"),
            Self::AppContainer { stage, error } => write!(f, "appcontainer: {stage}: {error}"),
            Self::ContainerRuntimeMissing => f.write_str("container runtime missing"),
            Self::Other(reason) => f.write_str(reason),
        }
    }
}

/// The result of running the real thing once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probe {
    Available {
        backend: String,
        version: Option<String>,
    },
    Unavailable(ProbeReason),
}

impl Probe {
    #[must_use]
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available { .. })
    }
}

/// One OS mechanism that confines a command to its run folder.
pub trait Backend: Send + Sync {
    /// The backend's name (`bwrap`, `seatbelt`, `appcontainer`, `container`).
    fn name(&self) -> &'static str;

    /// Runs the real mechanism once (a trivial program in the same shape as a command), so the
    /// answer is what a command would meet. The caller caches it per daemon start.
    fn probe(&self) -> Probe;

    /// The command that runs `spec` confined, to be started by the caller (inside an
    /// `imperium-limits` unit). It never falls back to running the program unconfined.
    ///
    /// # Errors
    ///
    /// A spec the backend cannot confine (a grant it cannot express, for example).
    fn command(&self, spec: &SandboxSpec) -> Result<Command, SandboxError>;

    /// Removes what [`Self::command`] started outside its own process tree (a container). Called
    /// once that tree is gone, however it ended, and after an interrupt.
    fn stop(&self, _spec: &SandboxSpec) {}
}
