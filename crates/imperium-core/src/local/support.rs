//! What the `llama-server` in use is too old for: its build is read once per version of its
//! file, the models it cannot run get a problem that names the update
//! ([`imperium_local::preflight`]). One of them that is the default model stays in
//! `models.default`, the user's setting: it is skipped, as an unset default is, until the server
//! can run it, and the listing and the session that skipped it say why.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use imperium_api::sync::lock;
use imperium_config::{LLAMACPP_ENDPOINT, Settings};
use imperium_local::supervisor::Supervisor;
use imperium_local::{preflight, runtime_check};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use serde_json::Value;

use super::LocalRuntime;
use crate::DaemonState;

/// How long a listing waits for `llama-server --version`. A slower server is read in the
/// background, and the next listing has what it said.
const SUPPORT_WAIT: Duration = Duration::from_secs(5);

/// The build of one version of a `llama-server` file.
#[derive(Debug)]
struct Probed {
    server: PathBuf,
    stamp: Option<(u64, Option<SystemTime>)>,
    build: Option<u64>,
}

#[derive(Debug, Default)]
pub(crate) struct Support {
    /// Held while a server is asked for its build, so it is asked once.
    probing: tokio::sync::Mutex<()>,
    known: Mutex<Option<Probed>>,
    /// The default models already reported as skipped since this daemon started.
    told: Mutex<HashSet<String>>,
}

impl Support {
    /// Reads the build of the server `slot` names, unless that version of the file was read
    /// already, and marks the models it cannot run.
    pub(super) async fn refresh(&self, slot: &Mutex<(String, PathBuf)>, supervisor: &Supervisor) {
        let _probing = self.probing.lock().await;
        let server = lock(slot).1.clone();
        let stamp = preflight::stamp(&server);
        if !self.knows(&server, stamp) {
            let build = match stamp {
                Some(_) => runtime_check::installed_build(&server).await,
                None => None,
            };
            tracing::info!(server = %server.display(), ?build, "read the llama.cpp build in use");
            let before = lock(&self.known).replace(Probed {
                server,
                stamp,
                build,
            });
            if before.is_some() {
                supervisor.forget_unsupported();
            }
        }
        self.mark(supervisor);
    }

    fn knows(&self, server: &Path, stamp: Option<(u64, Option<SystemTime>)>) -> bool {
        lock(&self.known)
            .as_ref()
            .is_some_and(|known| known.server == server && known.stamp == stamp)
    }

    /// Marks the models the build read last cannot run, such as after a new scan.
    pub(super) fn mark(&self, supervisor: &Supervisor) {
        let known = lock(&self.known);
        supervisor.mark_support(known.as_ref().and_then(|known| known.build));
    }

    /// The default model of `settings`, as `<endpoint>:<model>`, and why the server in use cannot
    /// run it; `None` when it can, or there is none.
    pub(crate) fn unsupported_default(
        &self,
        settings: &Settings,
        supervisor: &Supervisor,
    ) -> Option<(String, String)> {
        let spec = settings.models.spec_of(settings.models.default.as_deref()?);
        let (LLAMACPP_ENDPOINT, id) = spec.split_once(':')? else {
            return None;
        };
        let (_, problem) = supervisor
            .unsupported()
            .into_iter()
            .find(|(unsupported, _)| unsupported == id)?;
        Some((spec.to_string(), problem))
    }

    /// The notice to show beside `settings`' default model while it cannot run.
    pub(super) fn default_notice(
        &self,
        settings: &Settings,
        supervisor: &Supervisor,
    ) -> Option<String> {
        let (spec, problem) = self.unsupported_default(settings, supervisor)?;
        Some(format!(
            "{spec} is your default model, but it cannot run: it {problem}. Your setting is kept, \
             and new sessions wait for you to pick a model until it can run."
        ))
    }

    /// Whether `spec` has not been reported since this daemon started; it then counts as told.
    pub(crate) fn tell(&self, spec: &str) -> bool {
        lock(&self.told).insert(spec.to_string())
    }
}

impl LocalRuntime {
    /// [`Support::unsupported_default`] against the server in use.
    pub(crate) fn unsupported_default(&self, settings: &Settings) -> Option<(String, String)> {
        self.support.unsupported_default(settings, &self.supervisor)
    }

    /// [`Support::tell`].
    pub(crate) fn tell(&self, spec: &str) -> bool {
        self.support.tell(spec)
    }

    /// Reads the build of the server in use in the background ([`Support::refresh`]).
    pub(super) fn read_support(&self) -> tokio::task::JoinHandle<()> {
        let support = Arc::clone(&self.support);
        let slot = Arc::clone(&self.server);
        let supervisor = Arc::clone(&self.supervisor);
        tokio::spawn(async move { support.refresh(&slot, &supervisor).await })
    }
}

impl DaemonState {
    /// Brings the marks of the models llama.cpp cannot run up to date with the server in use,
    /// and reports a default model that got one. Nothing is run while
    /// local models are off.
    pub(crate) async fn check_runtime_support(&self) {
        if !self.settings().models.local.enabled {
            return;
        }
        let Some(local) = self.local_runtime() else {
            return;
        };
        // Past the wait the reading goes on by itself.
        let _ = tokio::time::timeout(SUPPORT_WAIT, local.read_support()).await;
        self.report_unsupported_default();
    }

    /// Logs, once per model, that the default model cannot run. The user's setting stays as it
    /// is ([`DaemonState::resolve_model`] skips it).
    pub(crate) fn report_unsupported_default(&self) {
        let Some(local) = self.local_runtime() else {
            return;
        };
        let settings = self.settings();
        if let Some((spec, problem)) = local.unsupported_default(&settings)
            && local.tell(&format!("log {spec}"))
        {
            tracing::warn!(%spec, "the default model is skipped: it {problem}");
        }
    }
}

/// Refuses writing a local model that cannot run here to `models.default` (by spec or table id),
/// with its problem.
pub(crate) fn refuse_unusable_default(
    state: &DaemonState,
    key: &str,
    value: &Value,
) -> Result<(), ErrorObject> {
    let (true, Some(named)) = (key == "models.default", value.as_str()) else {
        return Ok(());
    };
    // A name that is no model is refused by whoever writes it, with the names that work.
    let Ok(spec) = crate::onboarding::spec_of(state, named) else {
        return Ok(());
    };
    let problem = state
        .local_models()
        .models
        .into_iter()
        .find(|row| spec == format!("{}:{}", row.runtime, row.id))
        .and_then(|row| row.problem);
    match problem {
        None => Ok(()),
        Some(problem) => Err(ErrorObject::new(
            codes::INVALID_PARAMS,
            format!("{spec} cannot run here, so it is not made the default: {problem}"),
        )),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use imperium_local::gguf::GgufInfo;
    use imperium_local::hardware::Hardware;
    use imperium_local::scan::{Format, LocalModel};
    use imperium_local::supervisor::{LaunchFuture, LaunchSpec, Launcher, Runtimes};

    use super::*;

    #[derive(Debug)]
    struct NeverStarts;

    impl Launcher for NeverStarts {
        fn launch<'a>(&'a self, _: &'a LaunchSpec) -> LaunchFuture<'a> {
            Box::pin(async { Err("nothing is started here".into()) })
        }
    }

    fn qwen4_supervisor() -> Arc<Supervisor> {
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let hardware = Hardware {
            gpus: Vec::new(),
            ram_total_bytes: 64 << 30,
            ram_available_bytes: 64 << 30,
            cpu_cores: 8,
            unified_memory: false,
            overridden: true,
            vram_overridden: false,
        };
        let model = LocalModel {
            id: "qwen4".into(),
            path: PathBuf::from("qwen4.gguf"),
            parts: 1,
            size_bytes: 1 << 30,
            info: GgufInfo {
                architecture: Some("qwen4exp".into()),
                pre_tokenizer: Some("qwen4".into()),
                ..GgufInfo::default()
            },
            mmproj: None,
            repo: None,
            format: Format::Gguf,
        };
        Supervisor::start(
            vec![model],
            settings.runtime.llamacpp.clone(),
            Runtimes::default(),
            &hardware,
            Arc::new(NeverStarts),
        )
    }

    #[tokio::test]
    async fn the_installed_server_is_asked_for_its_build_again_once_it_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let server = dir.path().join("llama-server");
        let install = |version: &str| {
            std::fs::write(&server, format!("#!/bin/sh\necho 'version: {version}'\n")).unwrap();
            std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let supervisor = qwen4_supervisor();
        let support = Support::default();
        let slot = Mutex::new(("custom".to_string(), server.clone()));

        install("12180 (old)");
        support.refresh(&slot, &supervisor).await;
        let unsupported = supervisor.unsupported();
        assert_eq!(unsupported.len(), 1);
        assert!(unsupported[0].1.contains("b12969"), "{unsupported:?}");

        // An update in place, seen without a restart.
        install("12969 (74e7f4465)");
        support.refresh(&slot, &supervisor).await;
        assert!(supervisor.unsupported().is_empty());

        // A server that is gone judges nothing.
        std::fs::remove_file(&server).unwrap();
        support.refresh(&slot, &supervisor).await;
        assert!(supervisor.unsupported().is_empty());
    }
}
