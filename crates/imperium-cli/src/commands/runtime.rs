//! `imperium runtime`: inference runtimes, and the vLLM and Cursus servers under it.

use clap::Subcommand;

use std::path::PathBuf;

use crate::{cursus, local, vllm, whisper};

#[derive(Debug, Subcommand)]
pub(crate) enum RuntimeCommand {
    /// Download llama.cpp's latest release for this machine from github.com/ggml-org/llama.cpp,
    /// verified against the release's SHA-256 digests; falls back to the next build (CUDA 13,
    /// CUDA 12, Vulkan, CPU) when one does not run here, and to Imperium's pinned release when
    /// the latest has no build that runs. Shows the size and asks first.
    Install {
        /// Build to install, such as `windows-x64-vulkan`; defaults to the configured backend
        /// (`runtime.llamacpp.backend`), or the best that runs on this machine.
        #[arg(long)]
        pack: Option<String>,
        /// Approve the download without asking.
        #[arg(long)]
        yes: bool,
        /// Roll the machine-wide llama.cpp back to this (older) release for every user of the
        /// computer, after an administrator prompt. Without it, a release older than the
        /// machine-wide build in use is installed for you only.
        #[arg(long)]
        rollback: bool,
        /// Install this llama.cpp release instead of the latest: a build such as `b12900` or a
        /// version such as `v1.2.0` (read as the build it publishes). Old and new tags both work.
        #[arg(long)]
        tag: Option<String>,
    },
    /// Update llama.cpp to its latest release: downloads it beside the build in use, verified
    /// against the release's SHA-256 digests, checks that it starts and sees the GPU, then
    /// switches to it and keeps the old build for rollback (`imperium runtime use --build
    /// <old>`). For a llama-server you chose with `imperium runtime use <path>` the new build
    /// goes in a sibling folder that is then used instead, and your folder is never touched.
    /// Shows the size and asks first.
    Update {
        /// Approve the download without asking.
        #[arg(long)]
        yes: bool,
        /// Update to this llama.cpp release instead of the latest: a build such as `b12900` or
        /// a version such as `v1.2.0` (read as the build it publishes). It may be older than
        /// the build in use.
        #[arg(long)]
        tag: Option<String>,
    },
    /// Show whether llama-server runs and sees the GPU, and what to do when it does not; also
    /// whether a newer llama.cpp is available (looked for at most once a day).
    Status,
    /// List the llama-server executables found on this machine, including unpacked downloads
    /// in the home and Downloads folders. None is run until you adopt one with
    /// `imperium runtime use <path>` or `imperium config set runtime.llamacpp.custom_path <path>`.
    Candidates,
    /// Use an existing llama-server (runtime.llamacpp.custom_path), or with `--build` an
    /// installed llama.cpp build (a rollback to the one kept before an update); with neither,
    /// go back to the installed runtime.
    Use {
        path: Option<PathBuf>,
        /// An installed llama.cpp build such as `b12180`.
        #[arg(long, conflicts_with = "path")]
        build: Option<String>,
    },
    /// The managed `whisper-server` for dictation on this computer, from
    /// github.com/ggml-org/whisper.cpp. Nothing is downloaded unless you confirm.
    Whisper {
        #[command(subcommand)]
        command: WhisperCommand,
    },
    /// The managed vLLM environment for Hugging Face model folders (`vllm:<id>`). Nothing is
    /// downloaded unless you run `setup` and confirm.
    Vllm {
        #[command(subcommand)]
        command: VllmCommand,
    },
    /// The cursus-server for Cursus (Princeps) models (`cursus:<id>`). There are no release builds yet
    /// (`install` refuses until Imperium pins one): build it (`cargo build --release -p cursus-server --features cuda` in Imperium-Models
    /// models/cursus) and approve it with `use`. Nothing is searched for on PATH.
    Cursus {
        #[command(subcommand)]
        command: CursusCommand,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum WhisperCommand {
    /// Install the pinned release, verified against its SHA-256 digest. Shows the source and
    /// size and asks first.
    Install {
        /// Approve the download without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Update to the newest release that has a build for this computer.
    Update {
        /// Approve the download without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Show the installed release and the binary in use.
    Status,
}

#[derive(Debug, Subcommand)]
pub(crate) enum CursusCommand {
    /// Approve a cursus-server you built, at a terminal (there is no --yes): shows its path,
    /// size and SHA-256 without running it, then copies it into Imperium's data folder (the copy
    /// is what runs, re-checked at every launch), records whether it has CUDA, and sets
    /// runtime.cursus.custom_path.
    Use { path: PathBuf },
    /// Download and install the cursus-server release Imperium pins, at a terminal (there is no
    /// --yes). With no release pinned it refuses.
    Install,
    /// Replace the installed release with the pinned one, at a terminal.
    Update,
    /// Remove the installed release, at a terminal. A build you approved with `use` stays.
    Remove,
    /// Show the approved cursus-server and whether its copy is intact.
    Status,
}

#[derive(Debug, Subcommand)]
pub(crate) enum VllmCommand {
    /// Set up vLLM: a `uv` virtual environment with a pinned vLLM (`runtime.vllm.version`), or
    /// with `--docker` the official Docker image (`runtime.vllm.docker_image`). Shows the
    /// disk and GPU requirements and asks before downloading. Linux and WSL2 (from Windows, with `--wsl`).
    Setup {
        /// Pull the Docker image instead of making a virtual environment.
        #[arg(long)]
        docker: bool,
        /// Windows only: make the virtual environment inside a WSL2 distribution (`runtime.vllm.wsl_distro`, else WSL's default) and run vLLM there.
        #[arg(long, conflicts_with = "docker")]
        wsl: bool,
        /// Approve the download without asking.
        #[arg(long)]
        yes: bool,
        /// A vLLM version other than the setting or the pinned one.
        #[arg(long)]
        version: Option<String>,
    },
    /// Show what is set up and which vLLM the daemon starts.
    Status,
    /// Remove the managed environment (its folder, or the Docker image).
    Remove {
        /// Approve without asking.
        #[arg(long)]
        yes: bool,
    },
}

/// Runs one `imperium runtime` subcommand.
pub(crate) fn run(command: RuntimeCommand) -> anyhow::Result<()> {
    match command {
        RuntimeCommand::Install {
            pack,
            yes,
            rollback,
            tag,
        } => local::install_runtime(pack, yes, rollback, tag),
        RuntimeCommand::Update { yes, tag } => local::update_runtime(yes, tag),
        RuntimeCommand::Status => local::runtime_status(),
        RuntimeCommand::Candidates => local::runtime_candidates(),
        RuntimeCommand::Use { path, build } => local::use_server(path, build),
        RuntimeCommand::Vllm { command } => vllm_run(command),
        RuntimeCommand::Whisper { command } => match command {
            WhisperCommand::Install { yes } => whisper::install(false, yes),
            WhisperCommand::Update { yes } => whisper::install(true, yes),
            WhisperCommand::Status => whisper::status(),
        },
        RuntimeCommand::Cursus { command } => cursus_run(command),
    }
}

/// Runs one `imperium runtime vllm` subcommand.
fn vllm_run(command: VllmCommand) -> anyhow::Result<()> {
    match command {
        VllmCommand::Setup {
            docker,
            wsl,
            yes,
            version,
        } => vllm::setup(docker, wsl, yes, version),
        VllmCommand::Status => vllm::status(),
        VllmCommand::Remove { yes } => vllm::remove(yes),
    }
}

/// Runs one `imperium runtime cursus` subcommand.
fn cursus_run(command: CursusCommand) -> anyhow::Result<()> {
    match command {
        CursusCommand::Use { path } => cursus::use_server(path),
        CursusCommand::Install => cursus::install(false),
        CursusCommand::Update => cursus::install(true),
        CursusCommand::Remove => cursus::remove(),
        CursusCommand::Status => cursus::status(),
    }
}
