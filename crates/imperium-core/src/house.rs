//! `models.house` and `models.install_house`: the approved deployment model, offered and
//! downloaded only when its package names a source ([`imperium_local::house`]).

use std::sync::{Arc, Mutex, PoisonError};

use imperium_config::ContextLimit;
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::ModelHouseStatus;

use crate::state::DaemonState;

/// Whether an install runs, and why the last one failed.
static PROGRESS: Mutex<(bool, Option<String>)> = Mutex::new((false, None));

fn progress() -> std::sync::MutexGuard<'static, (bool, Option<String>)> {
    PROGRESS.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn status(state: &DaemonState) -> ModelHouseStatus {
    let catalogue = imperium_local::house::catalogue();
    let Some(package) = catalogue.approved() else {
        return ModelHouseStatus::default();
    };
    let settings = state.settings();
    let runtime = imperium_local::cursus_release::installed(state.data_dir())
        .ok()
        .flatten()
        .map(|release| release.tag);
    let context = match settings.runtime.cursus.context {
        ContextLimit::Tokens(tokens) => Some(tokens),
        _ => None,
    };
    let unmet = match state.local_runtime() {
        Some(local) => {
            imperium_local::house::unmet(package, local.hardware(), runtime.as_deref(), context)
        }
        None => vec!["Local models are off.".to_string()],
    };
    let dir = imperium_local::house::package_dir(&settings.models.download_dir(state.data_dir()));
    let (installing, error) = progress().clone();
    ModelHouseStatus {
        name: Some(package.name.clone()),
        size_bytes: package.size_bytes(),
        unmet,
        installed: package
            .files
            .iter()
            .all(|file| dir.join(&file.name).is_file()),
        installing,
        error,
        done_bytes: None,
        choice_reason: None,
    }
}

/// Starts the download. Nothing else changes: no default model, rule or setting.
pub(crate) fn install(state: Arc<DaemonState>) -> Result<ModelHouseStatus, ErrorObject> {
    crate::onboarding::require_local_on(&state, "downloading a model")?;
    let refuse = |why: String| ErrorObject::new(codes::INVALID_PARAMS, why);
    let catalogue = imperium_local::house::catalogue();
    let Some(package) = catalogue.approved().cloned() else {
        return Err(refuse("there is no approved model to install".into()));
    };
    let unmet = status(&state).unmet;
    if !unmet.is_empty() {
        return Err(refuse(unmet.join(" ")));
    }
    {
        let mut progress = progress();
        if progress.0 {
            return Err(refuse("it is already downloading".into()));
        }
        *progress = (true, None);
    }
    let dir =
        imperium_local::house::package_dir(&state.settings().models.download_dir(state.data_dir()));
    tokio::spawn(async move {
        let http = reqwest::Client::new();
        let result = imperium_local::house::install(&http, &package, &dir).await;
        *progress() = (false, result.err());
    });
    Ok(status(&state))
}
