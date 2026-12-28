//! `models.house` and `models.install_house`: the approved deployment model, offered and
//! downloaded only when its package names a source ([`imperium_local::house`]).

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use imperium_config::ContextLimit;
use imperium_local::hardware::Hardware;
use imperium_local::house::{Catalogue, Choice, Package};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::ModelHouseStatus;

use crate::state::DaemonState;

/// The install that runs, with why its package was chosen, and why the last one failed.
#[derive(Clone)]
struct Progress {
    running: Option<(Package, &'static str)>,
    error: Option<String>,
}

static PROGRESS: Mutex<Progress> = Mutex::new(Progress {
    running: None,
    error: None,
});

fn progress() -> std::sync::MutexGuard<'static, Progress> {
    PROGRESS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a choice is made from.
struct Machine<'a> {
    hardware: Option<&'a Hardware>,
    /// The installed `cursus-server` release.
    runtime: Option<String>,
    /// The configured tokens per call; `None` for `auto`.
    context: Option<u32>,
}

/// The package offered: the one downloading, so that it does not change under the download, else
/// the catalogue's choice for this computer.
fn chosen<'a>(
    catalogue: &'a Catalogue,
    dir: &Path,
    machine: &Machine<'_>,
    progress: &'a Progress,
) -> Option<Choice<'a>> {
    match &progress.running {
        Some((package, reason)) => Some(Choice {
            package,
            unmet: match machine.hardware {
                Some(hardware) => imperium_local::house::unmet(
                    package,
                    hardware,
                    machine.runtime.as_deref(),
                    machine.context,
                ),
                None => vec!["Local models are off.".to_string()],
            },
            reason: *reason,
        }),
        None => catalogue.choose(
            dir,
            machine.hardware,
            machine.runtime.as_deref(),
            machine.context,
        ),
    }
}

fn report(
    catalogue: &Catalogue,
    dir: &Path,
    machine: &Machine<'_>,
    progress: &Progress,
) -> ModelHouseStatus {
    let Some(choice) = chosen(catalogue, dir, machine, progress) else {
        return ModelHouseStatus::default();
    };
    let installing = progress.running.is_some();
    ModelHouseStatus {
        name: Some(choice.package.name.clone()),
        size_bytes: choice.package.size_bytes(),
        unmet: choice.unmet,
        installed: choice.package.present(dir),
        installing,
        error: progress.error.clone(),
        done_bytes: installing.then(|| choice.package.done_bytes(dir)),
        choice_reason: Some(choice.reason.to_string()),
    }
}

/// The package folder and what this daemon's computer and settings offer.
fn machine(state: &DaemonState) -> (std::path::PathBuf, Machine<'_>) {
    let settings = state.settings();
    let runtime = imperium_local::cursus_release::installed(state.data_dir())
        .ok()
        .flatten()
        .map(|release| release.tag);
    let context = match settings.runtime.cursus.context {
        ContextLimit::Tokens(tokens) => Some(tokens),
        _ => None,
    };
    let dir = imperium_local::house::package_dir(&settings.models.download_dir(state.data_dir()));
    let machine = Machine {
        hardware: state.local_runtime().map(|local| local.hardware()),
        runtime,
        context,
    };
    (dir, machine)
}

pub(crate) fn status(state: &DaemonState) -> ModelHouseStatus {
    let (dir, machine) = machine(state);
    let progress = progress().clone();
    report(
        &imperium_local::house::catalogue(),
        &dir,
        &machine,
        &progress,
    )
}

/// Starts the download. Nothing else changes: no default model, rule or setting.
pub(crate) fn install(state: Arc<DaemonState>) -> Result<ModelHouseStatus, ErrorObject> {
    crate::onboarding::require_local_on(&state, "downloading a model")?;
    let refuse = |why: String| ErrorObject::new(codes::INVALID_PARAMS, why);
    let catalogue = imperium_local::house::catalogue();
    let (dir, machine) = machine(&state);
    let package = {
        let mut progress = progress();
        if progress.running.is_some() {
            return Err(refuse("it is already downloading".into()));
        }
        let Some(choice) = chosen(&catalogue, &dir, &machine, &progress) else {
            return Err(refuse("there is no approved model to install".into()));
        };
        if !choice.unmet.is_empty() {
            return Err(refuse(choice.unmet.join(" ")));
        }
        let (package, reason) = (choice.package.clone(), choice.reason);
        *progress = Progress {
            running: Some((package.clone(), reason)),
            error: None,
        };
        package
    };
    tokio::spawn(async move {
        let http = reqwest::Client::new();
        let result = imperium_local::house::install(&http, &package, &dir).await;
        *progress() = Progress {
            running: None,
            error: result.err(),
        };
    });
    Ok(status(&state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalogue() -> Catalogue {
        Catalogue::parse(
            &serde_json::json!({"packages": [{
                "alias": imperium_local::house::ALIAS, "name": "Fixture", "runtime": "v1",
                "context": 1000,
                "files": [{"name": "weights.bin", "url": "https://example.invalid/w",
                           "sha256": "a".repeat(64), "size": 10}],
            }]})
            .to_string(),
        )
    }

    #[test]
    fn a_running_download_reports_its_bytes_and_why_it_was_chosen() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("weights.bin.part"), b"0123").unwrap();
        let catalogue = catalogue();
        let machine = Machine {
            hardware: None,
            runtime: None,
            context: None,
        };
        let idle = Progress {
            running: None,
            error: Some("broke off".into()),
        };
        let status = report(&catalogue, dir.path(), &machine, &idle);
        assert_eq!(status.done_bytes, None);
        assert_eq!(status.error.as_deref(), Some("broke off"));
        assert!(status.choice_reason.unwrap().ends_with('.'));
        let running = Progress {
            running: Some((catalogue.approved().unwrap().clone(), "Why.")),
            error: None,
        };
        // The catalogue no longer lists it: the download is still the one reported.
        let status = report(&Catalogue::default(), dir.path(), &machine, &running);
        assert!(status.installing);
        assert_eq!(status.name.as_deref(), Some("Fixture"));
        assert_eq!(status.done_bytes, Some(4));
        assert_eq!(status.choice_reason.as_deref(), Some("Why."));
    }
}
