//! Setting up models from the app without editing files: model folders (`models.add_folder`,
//! `models.remove_folder`), the default model (`models.use`), a test prompt (`models.test`),
//! and the llama.cpp runtime (`runtime.status`, `runtime.set_server`, `runtime.install`; the
//! update check, `runtime.update` and package-manager updates are in [`crate::llama_runtime`]).
//! Nothing downloads without the user's yes: `runtime.status` only lists what is on offer.
//!
//! Each change is written to the user's `config.toml` through the settings table (as
//! `config.set` does) and applied to the running daemon at once: the live settings take the new
//! value, the configuration layers kept for later model-settings saves are read again (so such a
//! save does not bring the old value back), and the model folders are scanned again.

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use imperium_api::{LocalModels, LocalRequest};
use imperium_config::{SetError, Settings};
use imperium_local::hardware::{Hardware, probe};
use imperium_local::runtime::{
    AutoInstall, GITHUB_API, Resolved, build_number, fetch_approved, fetch_exact, llama_cpp_ref,
    pack_for, pinned_build, ref_build, resolve, smoke_test, valid_ref,
};
use imperium_local::runtime_check::{
    self, find_existing, find_unverified, has_cuda_backend, home_dir,
};
use imperium_local::runtime_release::{Checked, SOURCE, plan, read_cache, update_packs};
use imperium_local::runtime_shared::{ELEVATE_WITH_HELPER, install_for_machine};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    LocalModelListResult, ModelAddEndpointParams, ModelAddEndpointResult, ModelFolderParams,
    ModelRescanResult, ModelTestParams, ModelTestResult, ModelUseParams, ModelUseResult,
    RUNTIME_INSTALL_PROGRESS, RuntimeDevice, RuntimeDownloadOffer, RuntimeInstallJob,
    RuntimeSetServerParams, RuntimeStatusResult,
};
use serde_json::{Value, json};

use crate::DaemonState;

/// The prompt `models.test` sends when given none.
const TEST_PROMPT: &str = "Say hello in one short sentence.";
/// Most tokens a test reply may use.
const TEST_MAX_TOKENS: u32 = 96;
/// How long a test may take, loading included.
const TEST_TIMEOUT: Duration = Duration::from_secs(300);
/// Install progress is announced at most this often.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

mod folders;
pub(crate) mod probe;
mod server;
#[cfg(test)]
mod tests;

pub(crate) use self::folders::*;
pub(crate) use self::probe::*;
pub(crate) use self::server::*;
