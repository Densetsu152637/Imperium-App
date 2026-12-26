//! `imperium models`: local models, the model folders and Hugging Face downloads.

use clap::Subcommand;

use std::path::PathBuf;

use imperium_protocol::methods::ModelDownloadParams;

use crate::{bench, local, pull, resources};

#[derive(Debug, Subcommand)]
pub(crate) enum ModelsCommand {
    /// List GGUF models in models.folders, whether each fits in memory, and what is loaded.
    Local,
    /// Check a downloaded model: its file, template and a short trial.
    Check { model: String },
    /// Unload an idle local model now, freeing its memory.
    Unload {
        /// The local model id, as `imperium resources` lists it.
        model: String,
    },
    /// List the quantisations a Hugging Face repository offers, with sizes and whether each
    /// fits this machine.
    Files {
        /// The repository, as owner/name.
        repo: String,
        /// A branch, tag, or commit.
        #[arg(long)]
        revision: Option<String>,
    },
    /// Download a model from Hugging Face into models.download_dir, showing progress.
    Pull {
        /// The repository, as owner/name.
        repo: String,
        /// The GGUF quantisation, such as Q4_K_M (the default); any case.
        #[arg(long, conflicts_with = "file")]
        quant: Option<String>,
        /// A file by name or path instead of a quantisation; every part when it is split.
        #[arg(long)]
        file: Option<String>,
        /// A branch, tag, or commit.
        #[arg(long, default_value = "main")]
        revision: String,
        /// Also download the multimodal projector (mmproj).
        #[arg(long)]
        mmproj: bool,
    },
    /// Stop a download; pulling the same model again resumes it.
    Cancel {
        /// The job id `pull` printed, such as dl-1.
        job_id: String,
    },
    /// List, add, or remove model folders (models.folders); changes are scanned at once.
    Folders {
        #[command(subcommand)]
        command: Option<FoldersCommand>,
    },
    /// Make a model the default for new sessions (models.default).
    Use {
        /// A local model id (from `imperium models local`), a model-table id, or
        /// <endpoint>:<model>.
        model: String,
    },
    /// Load a model and send it one short prompt, showing the reply and its speed.
    Test {
        /// As for `use`.
        model: String,
        /// The prompt to send instead of a short greeting.
        #[arg(long)]
        prompt: Option<String>,
    },
    /// Benchmark local models: load time, time to first token, prompt and generation speed,
    /// peak memory. Loads each model like any call does, waiting while the machine is saturated; saves
    /// the numbers per model and machine. Ctrl+C cancels.
    Bench {
        /// A local model id (from `imperium models local`); every model that can run when
        /// left out.
        model: Option<String>,
        /// List the saved results instead of running a benchmark.
        #[arg(long)]
        results: bool,
        /// Do not unload an idle loaded model first (its load time is then not measured).
        #[arg(long, conflicts_with = "results")]
        warm: bool,
    },
    /// Find the fastest server settings for a llama.cpp model that fit in memory, and load it
    /// with them from then on. Loads the model many times; what you set yourself is not changed.
    /// Ctrl+C cancels.
    Tune {
        /// A local model id (from `imperium models local`).
        model: String,
        /// Longest the search may take, in minutes (default 30).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1440))]
        minutes: Option<u32>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum FoldersCommand {
    /// List the model folders (the default).
    List,
    /// Add a folder and scan it.
    Add { path: PathBuf },
    /// Stop scanning a folder; nothing in it is touched.
    Remove { path: PathBuf },
    /// Scan the folders again and say what was found. Turns nothing on.
    Rescan,
}

/// Runs one `imperium models` subcommand.
pub(crate) fn run(command: ModelsCommand) -> anyhow::Result<()> {
    match command {
        ModelsCommand::Check { .. } => super::not_available("models check"),
        ModelsCommand::Local => local::list(),
        ModelsCommand::Unload { model } => resources::unload(model),
        ModelsCommand::Files { repo, revision } => pull::files(repo, revision),
        ModelsCommand::Pull {
            repo,
            quant,
            file,
            revision,
            mmproj,
        } => pull::pull(ModelDownloadParams {
            repo,
            quant,
            file,
            revision: Some(revision),
            mmproj,
        }),
        ModelsCommand::Cancel { job_id } => pull::cancel(job_id),
        ModelsCommand::Folders { command } => match command {
            None | Some(FoldersCommand::List) => local::folders(),
            Some(FoldersCommand::Add { path }) => local::add_folder(&path),
            Some(FoldersCommand::Remove { path }) => local::remove_folder(&path),
            Some(FoldersCommand::Rescan) => local::rescan(),
        },
        ModelsCommand::Use { model } => local::use_model(model),
        ModelsCommand::Test { model, prompt } => local::test_model(model, prompt),
        ModelsCommand::Tune { model, minutes } => local::tune(model, minutes),
        ModelsCommand::Bench {
            model,
            results,
            warm,
        } => {
            if results {
                bench::results(model)
            } else {
                bench::run(model, warm)
            }
        }
    }
}
